use crate::audio::{mix_to_mono, resample_linear, TARGET_SAMPLE_RATE};
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct AudioInputDevice {
    pub name: String,
    pub is_loopback: bool,
}

pub fn list_input_devices() -> Vec<AudioInputDevice> {
    let host = cpal::default_host();
    let mut devices = Vec::new();
    if let Ok(inputs) = host.input_devices() {
        for dev in inputs {
            if let Ok(name) = dev.name() {
                devices.push(AudioInputDevice {
                    name,
                    is_loopback: false,
                });
            }
        }
    }
    // On Windows WASAPI, output devices can also be opened as input streams for desktop loopback!
    #[cfg(windows)]
    if let Ok(outputs) = host.output_devices() {
        for dev in outputs {
            if let Ok(name) = dev.name() {
                devices.push(AudioInputDevice {
                    name: format!("{name} (Desktop Loopback)"),
                    is_loopback: true,
                });
            }
        }
    }
    devices
}

pub struct LiveRecorder {
    stream: Option<Stream>,
    pub samples_16k: Arc<Mutex<Vec<f32>>>,
    pub level_peaks: Arc<Mutex<VecDeque<f32>>>,
    pub current_rms: Arc<AtomicU32>,
    pub paused: Arc<AtomicBool>,
    pub active: bool,
}

impl LiveRecorder {
    pub fn new() -> Self {
        Self {
            stream: None,
            samples_16k: Arc::new(Mutex::new(Vec::new())),
            level_peaks: Arc::new(Mutex::new(VecDeque::from(vec![0.0; 120]))),
            current_rms: Arc::new(AtomicU32::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
            active: false,
        }
    }

    pub fn start(&mut self, device_info: Option<&AudioInputDevice>) -> Result<String> {
        self.stop();
        self.samples_16k.lock().clear();
        {
            let mut peaks = self.level_peaks.lock();
            peaks.clear();
            for _ in 0..120 {
                peaks.push_back(0.0);
            }
        }
        self.paused.store(false, Ordering::Relaxed);

        let host = cpal::default_host();
        let (device, chosen_name) = if let Some(info) = device_info {
            if info.is_loopback {
                let raw_name = info
                    .name
                    .strip_suffix(" (Desktop Loopback)")
                    .unwrap_or(&info.name);
                let found = host
                    .output_devices()?
                    .find(|d| d.name().ok().as_deref() == Some(raw_name))
                    .ok_or_else(|| anyhow!("Loopback device '{}' not found", raw_name))?;
                (found, info.name.clone())
            } else {
                let found = host
                    .input_devices()?
                    .find(|d| d.name().ok().as_deref() == Some(info.name.as_str()))
                    .ok_or_else(|| anyhow!("Input device '{}' not found", info.name))?;
                (found, info.name.clone())
            }
        } else {
            let dev = host
                .default_input_device()
                .ok_or_else(|| anyhow!("No default microphone found"))?;
            let name = dev.name().unwrap_or_else(|_| "Default Microphone".into());
            (dev, name)
        };

        let config = if device_info.map(|d| d.is_loopback).unwrap_or(false) {
            device.default_output_config()?
        } else {
            device.default_input_config()?
        };

        let sample_rate = config.sample_rate().0;
        let channels = config.channels() as usize;
        let samples_ref = self.samples_16k.clone();
        let peaks_ref = self.level_peaks.clone();
        let rms_ref = self.current_rms.clone();
        let paused_ref = self.paused.clone();

        let err_fn = |err| tracing::error!("Audio capture stream error: {err}");

        let push_chunk = move |mono: Vec<f32>| {
            if paused_ref.load(Ordering::Relaxed) || mono.is_empty() {
                rms_ref.store(0.0f32.to_bits(), Ordering::Relaxed);
                return;
            }
            let rms = (mono.iter().map(|s| s * s).sum::<f32>() / mono.len() as f32).sqrt();
            rms_ref.store(rms.to_bits(), Ordering::Relaxed);
            {
                let mut peaks = peaks_ref.lock();
                if peaks.len() >= 120 {
                    peaks.pop_front();
                }
                peaks.push_back((rms * 3.5).clamp(0.0, 1.0));
            }
            let resampled = resample_linear(&mono, sample_rate, TARGET_SAMPLE_RATE);
            samples_ref.lock().extend_from_slice(&resampled);
        };

        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[f32], _| push(mix_to_mono(data, channels)),
                    err_fn,
                    None,
                )?
            }
            SampleFormat::I16 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[i16], _| {
                        let f: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                        push(mix_to_mono(&f, channels));
                    },
                    err_fn,
                    None,
                )?
            }
            SampleFormat::U16 => {
                let push = push_chunk;
                device.build_input_stream(
                    &config.into(),
                    move |data: &[u16], _| {
                        let f: Vec<f32> = data
                            .iter()
                            .map(|&s| (s as f32 - 32768.0) / 32768.0)
                            .collect();
                        push(mix_to_mono(&f, channels));
                    },
                    err_fn,
                    None,
                )?
            }
            fmt => return Err(anyhow!("Unsupported audio capture format: {fmt:?}")),
        };

        stream.play()?;
        self.stream = Some(stream);
        self.active = true;
        Ok(chosen_name)
    }

    pub fn stop(&mut self) {
        self.stream = None;
        self.active = false;
        self.paused.store(false, Ordering::Relaxed);
        self.current_rms.store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    pub fn recorded_duration_secs(&self) -> f64 {
        self.samples_16k.lock().len() as f64 / TARGET_SAMPLE_RATE as f64
    }

    pub fn current_level(&self) -> f32 {
        (f32::from_bits(self.current_rms.load(Ordering::Relaxed)) * 3.5).clamp(0.0, 1.0)
    }

    pub fn take_samples(&self) -> Vec<f32> {
        self.samples_16k.lock().clone()
    }
}
