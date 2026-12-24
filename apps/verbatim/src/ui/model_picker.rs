use crate::focus::Named;
use crate::models::{installed_models, AsrBackend, LocalModel};
use crate::storage::AppSettings;
use crate::theme::semibold;
use egui::{ComboBox, Ui};

/// Model name, hardware line and whether it runs on the GPU, for the engine card and status bar.
pub fn engine_summary(settings: &AppSettings) -> (String, String, bool) {
    if settings.default_backend == AsrBackend::OpenAiApi {
        let profile = settings.active_profile();
        let model = profile
            .map(|p| p.model.trim())
            .filter(|m| !m.is_empty())
            .unwrap_or("API model")
            .to_string();
        let name = profile.map(|p| p.name.trim()).filter(|n| !n.is_empty());
        let hw = match name {
            Some(n) => format!("Cloud transcription · {n}"),
            None => "Cloud transcription".to_string(),
        };
        return (model, hw, false);
    }
    let model = crate::models::find_spec(&settings.default_model_id)
        .map(|s| crate::ui::models_view::display_name(&s).to_string())
        .unwrap_or_else(|| match settings.default_model_id.as_str() {
            "" => "No Model Selected".into(),
            id => id.to_string(),
        });
    let gpu = match settings.default_backend {
        AsrBackend::WhisperCpp => cfg!(feature = "vulkan").then_some("Whisper.cpp · Vulkan GPU"),
        // Faster on the processor than on any graphics card.
        AsrBackend::MoonshineOnnx => None,
        _ => match crate::ui::models_view::parakeet_runs_on(settings.use_gpu) {
            "NVIDIA CUDA" => Some("NVIDIA GPU · CUDA"),
            "DirectML" => Some("GPU · DirectML"),
            _ => None,
        },
    }
    .filter(|_| settings.use_gpu);
    match gpu {
        Some(label) => (model, label.to_string(), true),
        None => (model, format!("{} CPU Threads", settings.cpu_threads), false),
    }
}

/// The name the Models page uses, or the file name of a custom model.
fn label(model: &LocalModel) -> &str {
    crate::models::find_spec(&model.id).map_or(model.name.as_str(), |s| crate::ui::models_view::display_name(&s))
}

/// Never switch from local processing to a remote API as a fallback.
pub fn select_installed(backend: &mut AsrBackend, id: &mut String, installed: &[LocalModel]) {
    if *backend == AsrBackend::OpenAiApi
        || installed
            .iter()
            .any(|m| m.backend == *backend && m.id == *id)
    {
        return;
    }
    if let Some(first) = installed
        .iter()
        .find(|m| m.backend == *backend)
        .or(installed.first())
    {
        *backend = first.backend;
        id.clone_from(&first.id);
    } else {
        id.clear();
    }
}

pub fn show(
    ui: &mut Ui,
    backend: &mut AsrBackend,
    id: &mut String,
    width: f32,
    defaults: bool,
) -> bool {
    let old = (*backend, id.clone());
    let installed = installed_models();
    select_installed(backend, id, &installed);
    let local_missing = installed.is_empty() && *backend != AsrBackend::OpenAiApi;
    ui.label(semibold(if defaults {
        "Default Engine"
    } else {
        "Engine"
    }));
    ComboBox::from_id_salt("installed_engine").show_named(ui, "Engine", width, if local_missing {
            "No local models installed"
        } else {
            backend.label()
        }, |ui| {
            for &b in AsrBackend::ALL {
                if b == AsrBackend::OpenAiApi || installed.iter().any(|m| m.backend == b) {
                    ui.selectable_value(backend, b, b.label());
                }
            }
        });
    ui.end_row();
    select_installed(backend, id, &installed);
    if *backend != AsrBackend::OpenAiApi {
        ui.label(semibold(if defaults {
            "Default Local Model"
        } else {
            "Model"
        }));
        if let Some(current) = installed.iter().find(|m| m.id == *id) {
            ComboBox::from_id_salt("installed_model").show_named(ui, "Model", width, label(current), |ui| {
                    for m in installed.iter().filter(|m| m.backend == *backend) {
                        ui.selectable_value(id, m.id.clone(), label(m));
                    }
                });
        } else {
            ui.label("Download a transcription model in Models.");
        }
        ui.end_row();
    } else {
        // In the place of the model, so the rows below stay where they are.
        ui.label(semibold("Privacy"));
        ui.label("Audio and prompt go to the active API profile.");
        ui.end_row();
    }
    old.0 != *backend || old.1 != *id
}

#[test]
fn unavailable_models_never_select_a_remote_service() {
    let mut backend = AsrBackend::ParakeetOnnx;
    let mut id = String::from("missing");
    select_installed(&mut backend, &mut id, &[]);
    assert_eq!(backend, AsrBackend::ParakeetOnnx);
    assert!(id.is_empty());
    let installed = [LocalModel {
        backend: AsrBackend::WhisperCpp,
        id: "custom:local".into(),
        name: "local".into(),
    }];
    select_installed(&mut backend, &mut id, &installed);
    assert_eq!(backend, AsrBackend::WhisperCpp);
    assert_eq!(id, "custom:local");
    backend = AsrBackend::OpenAiApi;
    select_installed(&mut backend, &mut id, &installed);
    assert_eq!(backend, AsrBackend::OpenAiApi);
}

#[test]
fn a_new_install_has_a_name_in_the_sidebar() {
    let settings = AppSettings { default_backend: AsrBackend::ParakeetOnnx, default_model_id: String::new(), ..Default::default() };
    assert_eq!(engine_summary(&settings).0, "No Model Selected");
}
