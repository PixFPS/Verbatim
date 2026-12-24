//! Who made each model, shown as a logo at the left of its row on the Models page.
//!
//! The marks are drawn in their own colors on transparent, rendered from vectors at
//! 160 px and scaled down once to the exact pixels a row needs. NVIDIA, OpenAI, FFmpeg
//! and Hugging Face come from Simple Icons (CC0 1.0); SpeechBrain and Silero follow
//! the logos on their own sites. The trademarks belong to their owners and only
//! identify where a model comes from.
use crate::models::{DIARIZATION_ID, FFMPEG_ID, NVIDIA_PACK_ID, SEPARATION_ID, SILERO_ID};
use crate::theme::MUTED;
use egui::{Color32, Rect, Sense, TextureHandle, Ui, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Nvidia,
    OpenAi,
    HuggingFace,
    UsefulSensors,
    SpeechBrain,
    Silero,
    Ffmpeg,
    Custom,
}

impl Provider {
    pub fn of(model_id: &str) -> Self {
        match model_id {
            NVIDIA_PACK_ID | DIARIZATION_ID => Self::Nvidia,
            SEPARATION_ID => Self::SpeechBrain,
            SILERO_ID => Self::Silero,
            FFMPEG_ID => Self::Ffmpeg,
            id if id.starts_with("parakeet") || id.starts_with("nemotron") => Self::Nvidia,
            id if id.starts_with("whisper-distil") => Self::HuggingFace,
            id if id.starts_with("whisper") => Self::OpenAi,
            id if id.starts_with("moonshine") => Self::UsefulSensors,
            _ => Self::Custom,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::OpenAi => "OpenAI",
            Self::HuggingFace => "Hugging Face",
            Self::UsefulSensors => "Useful Sensors",
            Self::SpeechBrain => "SpeechBrain",
            Self::Silero => "Silero",
            Self::Ffmpeg => "FFmpeg",
            Self::Custom => "Custom",
        }
    }

    fn mark(self) -> Option<&'static [u8]> {
        Some(match self {
            Self::Nvidia => include_bytes!("../../assets/logos/nvidia.png"),
            Self::OpenAi => include_bytes!("../../assets/logos/openai.png"),
            Self::HuggingFace => include_bytes!("../../assets/logos/huggingface.png"),
            Self::Ffmpeg => include_bytes!("../../assets/logos/ffmpeg.png"),
            Self::Silero => include_bytes!("../../assets/logos/silero.png"),
            Self::SpeechBrain => include_bytes!("../../assets/logos/speechbrain.png"),
            _ => return None,
        })
    }

    /// The mark at exactly `px` screen pixels. Letting the GPU shrink the 160 px
    /// image skips most of its pixels, which breaks up thin lines.
    fn texture(self, ui: &Ui, px: u32) -> Option<TextureHandle> {
        let png = self.mark()?;
        let id = egui::Id::unique(("provider_logo", self, px));
        if let Some(tex) = ui.data(|d| d.get_temp::<TextureHandle>(id)) {
            return Some(tex);
        }
        let rgba = image::load_from_memory(png).ok()?.to_rgba8();
        let tex = ui.ctx().load_texture(format!("logo-{self:?}-{px}"), scaled_mark(&rgba, px), egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, tex.clone()));
        Some(tex)
    }
}

fn scaled_mark(rgba: &image::RgbaImage, px: u32) -> egui::ColorImage {
    // Weight colors by coverage first, so clear pixels can't darken the edges.
    let mut mark = image::Rgba32FImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0.map(|v| v as f32 / 255.0);
        image::Rgba([r * a, g * a, b * a, a])
    });
    mark = image::imageops::resize(&mark, px, px, image::imageops::FilterType::CatmullRom);
    let pixels = mark.pixels().map(|p| {
        let a = p[3].clamp(0.0, 1.0);
        let byte = |v: f32| (v.clamp(0.0, a) * 255.0).round() as u8;
        Color32::from_rgba_premultiplied(byte(p[0]), byte(p[1]), byte(p[2]), byte(a))
    });
    egui::ColorImage::new([px as usize; 2], pixels.collect())
}

/// The provider's logo, `size` points wide. A plain glyph for models without one.
pub fn show(ui: &mut Ui, provider: Provider, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    // One texture pixel per screen pixel, on the pixel grid.
    let scale = ui.ctx().pixels_per_point();
    let px = (size * scale).round().max(1.0);
    match provider.texture(ui, px as u32) {
        Some(tex) => {
            let corner = (rect.min.to_vec2() * scale).round() / scale;
            let mark = Rect::from_min_size(corner.to_pos2(), Vec2::splat(px / scale));
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(tex.id(), mark, uv, Color32::WHITE);
        }
        None => crate::paint::paint_nav_models(ui.painter(), rect.center(), size * 0.6, MUTED),
    }
    response.on_hover_text(provider.name())
}

#[test]
fn every_offered_model_has_a_real_logo() {
    for id in crate::models::OFFERED_MODEL_IDS {
        assert!(Provider::of(id).mark().is_some(), "{id}");
    }
    use Provider::*;
    for p in [Nvidia, OpenAi, HuggingFace, Ffmpeg, Silero, SpeechBrain] {
        let img = image::load_from_memory(p.mark().unwrap()).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (160, 160));
        assert_eq!(img.get_pixel(0, 0)[3], 0, "{p:?} has no background");
        // Scaled down, the mark keeps its share of the space covered.
        let small = scaled_mark(&img, 40);
        assert_eq!(small.resolution(), [40, 40]);
        let full = img.pixels().map(|px| px[3] as f32).sum::<f32>() / (160.0 * 160.0);
        let share = small.pixels().iter().map(|c| c.a() as f32).sum::<f32>() / (40.0 * 40.0);
        assert!(full > 20.0 && (full - share).abs() < 4.0, "{p:?}: {full} vs {share}");
    }
}
