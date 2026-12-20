use crate::models::{installed_models, AsrBackend, LocalModel};
use crate::theme::semibold;
use egui::{ComboBox, Ui};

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
        "Default Backend"
    } else {
        "Engine"
    }));
    ComboBox::from_id_salt("installed_engine")
        .width(width)
        .selected_text(if local_missing {
            "No local models installed"
        } else {
            backend.label()
        })
        .show_ui(ui, |ui| {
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
            ComboBox::from_id_salt("installed_model")
                .width(width)
                .selected_text(&current.name)
                .show_ui(ui, |ui| {
                    for m in installed.iter().filter(|m| m.backend == *backend) {
                        ui.selectable_value(id, m.id.clone(), &m.name);
                    }
                });
        } else {
            ui.label("Download a transcription model in Models.");
        }
        ui.end_row();
    } else if !defaults {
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
