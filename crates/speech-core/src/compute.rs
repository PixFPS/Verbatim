//! Shared local inference policy. Each session can fall back independently.
use anyhow::{Context, Result};
use ort::{
    session::{Session as OrtSession, SessionInputs},
    value::DynValue,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Separation {
    #[default]
    Fast,
    Detailed,
}

pub fn max_threads() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(8)
}

pub fn default_threads() -> usize {
    (max_threads() / 2).clamp(2, 12).min(max_threads())
}

pub struct Session {
    inner: OrtSession,
    path: PathBuf,
    threads: usize,
    gpu: bool,
}

#[cfg(windows)]
#[derive(Clone, Copy)]
enum GpuBackend {
    Cuda,
    DirectMl,
    Cpu,
}

impl Session {
    #[cfg(windows)]
    fn open_with(path: &Path, threads: usize, backend: GpuBackend) -> Result<OrtSession> {
        let builder = OrtSession::builder(environment()?)?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .with_intra_op_spinning(false)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut builder = match backend {
            GpuBackend::Cuda => {
                use ort::ep::CUDA;
                let provider = CUDA::default().build().error_on_failure();
                builder
                    .with_execution_providers([provider])
                    .map_err(|e| anyhow::anyhow!("{e}"))?
            }
            GpuBackend::DirectMl => {
                use ort::ep::{directml::PerformancePreference, DirectML};
                let provider = DirectML::default()
                    .with_performance_preference(PerformancePreference::HighPerformance)
                    .build()
                    .error_on_failure();
                builder
                    .with_parallel_execution(false)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
                    .with_memory_pattern(false)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
                    .with_execution_providers([provider])
                    .map_err(|e| anyhow::anyhow!("{e}"))?
            }
            GpuBackend::Cpu => builder,
        };
        builder
            .commit_from_file(path)
            .with_context(|| format!("Loading {}", path.display()))
    }

    fn open(path: &Path, threads: usize, gpu: bool) -> Result<OrtSession> {
        #[cfg(windows)]
        {
            if !gpu {
                return Self::open_with(path, threads, GpuBackend::Cpu);
            }
            // Prefer CUDA on NVIDIA GPUs (avoids DirectML's Reshape bugs and is faster),
            // then fall back to DirectML (AMD/Intel), then CPU.
            if let Ok(sess) = Self::open_with(path, threads, GpuBackend::Cuda) {
                return Ok(sess);
            }
            Self::open_with(path, threads, GpuBackend::DirectMl)
        }
        #[cfg(not(windows))]
        {
            let _ = gpu;
            let mut builder = OrtSession::builder(environment()?)?
                .with_intra_threads(threads)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .with_intra_op_spinning(false)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            builder
                .commit_from_file(path)
                .with_context(|| format!("Loading {}", path.display()))
        }
    }

    pub fn new(path: &Path, threads: usize, gpu: bool) -> Result<Self> {
        let threads = threads.clamp(1, max_threads());
        let mut gpu = gpu && cfg!(windows);
        let inner = Self::open(path, threads, gpu).or_else(|e| {
            if !gpu {
                return Err(e);
            }
            tracing::warn!(
                "DirectML unavailable for {} ({e:#}). Using CPU.",
                path.display()
            );
            gpu = false;
            Self::open(path, threads, false)
        })?;
        Ok(Self {
            inner,
            path: path.into(),
            threads,
            gpu,
        })
    }

    // Some dynamic graphs only fail when the first real input reaches the GPU.
    // Keep borrowed inputs alive for one retry, then stay on CPU for this model.
    pub fn run<'i, 'v: 'i, const N: usize>(
        &mut self,
        inputs: impl Into<SessionInputs<'i, 'v, N>>,
    ) -> Result<Vec<DynValue>> {
        let inputs = inputs.into();
        let infer = |session: &mut OrtSession| -> ort::Result<Vec<DynValue>> {
            let outputs = match &inputs {
                SessionInputs::ValueArray(values) => session.run(values.as_slice())?,
                SessionInputs::ValueSlice(values) => session.run(*values)?,
                SessionInputs::ValueMap(values) => session.run(
                    values
                        .iter()
                        .map(|(name, value)| (name.as_ref(), value.view()))
                        .collect::<Vec<_>>(),
                )?,
            };
            Ok(outputs.into_iter().map(|(_, v)| v).collect())
        };
        match infer(&mut self.inner) {
            Err(e) if self.gpu => {
                tracing::warn!(
                    "DirectML inference failed for {} ({e}). Retrying on CPU.",
                    self.path.display()
                );
                self.inner = Self::open(&self.path, self.threads, false)?;
                self.gpu = false;
                Ok(infer(&mut self.inner)?)
            }
            result => Ok(result?),
        }
    }

    pub fn metadata(&self) -> ort::Result<ort::session::ModelMetadata<'_>> {
        self.inner.metadata()
    }

    pub fn uses_gpu(&self) -> bool {
        self.gpu
    }

    /// An integer input in the element type the model declares for it: some
    /// exports of the same model take `int32` where others take `int64`.
    pub fn int_input(&self, index: usize, shape: &[usize], values: &[i64]) -> Result<DynValue> {
        use ort::value::{Tensor, TensorElementType};
        let int32 = self
            .inner
            .inputs()
            .get(index)
            .and_then(|input| input.dtype().tensor_type())
            == Some(TensorElementType::Int32);
        Ok(if int32 {
            let values: Vec<i32> = values.iter().map(|&v| v as i32).collect();
            Tensor::from_array((shape.to_vec(), values))?.into_dyn()
        } else {
            Tensor::from_array((shape.to_vec(), values.to_vec()))?.into_dyn()
        })
    }
}

fn environment() -> Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    static INIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let _guard = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    // On Windows, if Ollama's bundled CUDA 13 runtime is installed, add it to PATH so
    // onnxruntime_providers_cuda.dll finds cublas64_13.dll / cublasLt64_13.dll automatically.
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let cuda13 = PathBuf::from(local).join(r"Programs\Ollama\lib\ollama\cuda_v13");
        if cuda13.is_dir() {
            let cuda13_lower = cuda13.to_string_lossy().to_ascii_lowercase();
            let cur = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = std::env::split_paths(&cur).collect::<Vec<_>>();
            if !paths
                .iter()
                .any(|p| p.to_string_lossy().to_ascii_lowercase().trim_end_matches('\\') == cuda13_lower)
            {
                paths.insert(0, cuda13);
                if let Ok(joined) = std::env::join_paths(paths) {
                    // Safety: serialized by INIT_LOCK before ONNX Runtime spawns provider threads.
                    unsafe { std::env::set_var("PATH", joined) };
                }
            }
        }
    }
    let env = ort::init()
        .with_name(env!("CARGO_PKG_NAME"))
        .with_telemetry(false)
        .build()?;
    Ok(ENV.get_or_init(|| env))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sensible_defaults() {
        assert_eq!(Separation::default(), Separation::Fast);
        assert!((1..=max_threads()).contains(&default_threads()));
    }
}
