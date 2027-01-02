//! The setup step for dictation: one switch that picks the model, and one for all the settings.

use crate::protocol::{DaemonConfig, LocalSpeechModel};
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use crate::ui::settings::{row_rule, setting_row};
use crate::ui::voice_settings::{
    self, VoiceAction, VoiceOutcome, VoiceView, best_setup, format_languages_short, format_model_size, local_model,
    runs_on_graphics,
};
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, card, muted, toggle_switch};
use crate::ui::dispatch_settings;
use egui::Ui;
use serde_json::json;

/// What is known about the computer that dictation runs on.
pub(super) struct Computer {
    /// The language of the desktop, like `en`.
    pub language: String,
    pub graphics: bool,
}

/// The language of a locale like `de_DE.UTF-8`.
pub(super) fn language_of(locale: &str) -> Option<String> {
    let name = locale.split(['_', '-', '.', '@']).next()?.to_lowercase();
    (name.len() >= 2 && name != "posix" && name.bytes().all(|b| b.is_ascii_lowercase())).then_some(name)
}

pub(super) fn show(ui: &mut Ui, p: &Palette, state: &mut AppState, computer: &Computer, advanced: &mut bool) {
    let ConnectionState::Connected(info) = &state.connection else {
        ui.add(
            egui::Label::new(muted(
                p,
                "Connect this computer to set up dictation, or continue and open Voice later.",
            ))
            .wrap(),
        );
        return;
    };
    if !state.features().speech_settings {
        ui.add(egui::Label::new(muted(p, "Update the connected computer to enable dictation.")).wrap());
        return;
    }
    let host = info.hostname.clone();
    let mut out = VoiceOutcome { action: state.voice_models.refresh(ui.ctx()), ..VoiceOutcome::default() };
    let models = &state.voice_models;
    let mut is_cloud = false;
    if let Some(config) = state.daemon_config.as_mut().filter(|config| config.features.is_some()) {
        card(ui, p, |ui| {
            let locked = config.env_overrides.get("features.dictation.enabled").cloned();
            let mut enabled = config.features.as_ref().is_some_and(|features| features.dictation.enabled);
            let hint = match &locked {
                Some(name) => format!("Set by {name}."),
                None if enabled => "Click the microphone in the message box to talk.".to_owned(),
                None => "Picks the best model for your language and computer, and downloads it.".to_owned(),
            };
            setting_row(ui, p, "Enable dictation", &hint, |ui| {
                // The models have to be known to pick one.
                let is_ready = locked.is_none() && (enabled || models.loaded);
                ui.add_enabled_ui(is_ready, |ui| {
                    if toggle_switch(ui, p, &mut enabled, "Enable dictation") {
                        turn(config, &models.models, computer, enabled, &mut out);
                    }
                });
            });
            is_cloud = config.features.as_ref().is_some_and(|features| features.dictation.stt.provider != "local");
            if enabled {
                show_model(ui, p, config, models, computer, &mut out);
            }
            row_rule(ui, p);
            setting_row(ui, p, "Show advanced settings", "Choose the provider, language, model and device yourself.", |ui| {
                toggle_switch(ui, p, advanced, "Show advanced settings");
            });
        });
        ui.add_space(12.0);
        let place = if is_cloud {
            "The provider receives your audio and may charge for it."
        } else {
            "Your voice stays on that computer."
        };
        let target = if host.trim().is_empty() {
            "the connected computer"
        } else {
            host.as_str()
        };
        ui.add(
            egui::Label::new(muted(
                p,
                format!("These settings save at once on {target}, even if you leave without saving. {place}"),
            ))
            .wrap(),
        );
    } else {
        ui.add(
            egui::Label::new(muted(
                p,
                "Voice settings aren’t ready yet. You can continue and open Voice later.",
            ))
            .wrap(),
        );
        return;
    }
    if *advanced {
        ui.add_space(24.0);
        let view = VoiceView {
            connected: true,
            supported: true,
            config: state.daemon_config.as_mut(),
            models: &mut state.voice_models,
            drafts: &mut state.voice_drafts,
        };
        let more = voice_settings::show_controls(ui, p, view, true);
        out.daemon_patch = more.daemon_patch.or(out.daemon_patch);
        out.action = more.action.or(out.action);
    }
    dispatch_settings(state, out.daemon_patch, out.action);
}

/// Turns dictation on or off. A setup that works stays as it is. Without one, the best one for this
/// computer is chosen and its model downloads.
fn turn(config: &mut DaemonConfig, models: &[LocalSpeechModel], computer: &Computer, on: bool, out: &mut VoiceOutcome) {
    let is_locked = locks_model(config);
    let Some(features) = config.features.as_mut() else { return };
    features.dictation.enabled = on;
    let works = features.dictation.stt.provider != "local"
        || local_model(models, &features.dictation.stt).is_some_and(|model| model.status == "installed" || model.is_busy());
    if on && !works && !is_locked {
        apply_best(config, models, computer, out);
    } else {
        out.daemon_patch = Some(json!({ "features": { "dictation": { "enabled": on } } }));
    }
}

/// Whether a variable of the daemon decides about the model or where it runs.
fn locks_model(config: &DaemonConfig) -> bool {
    ["provider", "model", "device"]
        .iter()
        .any(|name| config.env_overrides.contains_key(&format!("features.dictation.stt.{name}")))
}

fn apply_best(config: &mut DaemonConfig, models: &[LocalSpeechModel], computer: &Computer, out: &mut VoiceOutcome) {
    let sets_language = !config.env_overrides.contains_key("features.dictation.stt.language");
    let Some(features) = config.features.as_mut() else { return };
    let stt = &mut features.dictation.stt;
    let mut patch = json!({ "provider": "local" });
    stt.provider = "local".to_owned();
    if let Some((model, device)) = best_setup(models, &computer.language, computer.graphics) {
        patch["model"] = json!(model.id);
        patch["device"] = json!(device);
        stt.model = Some(model.id.clone());
        stt.device = Some(device.to_owned());
        if model.status != "installed" && !model.is_busy() {
            out.action = Some(VoiceAction::DownloadModel(model.id.clone()));
        }
    }
    // The daemon takes audio for English unless it is told otherwise.
    if sets_language && stt.language.as_deref().unwrap_or_default().is_empty() && computer.language != "en" {
        patch["language"] = json!(computer.language);
        stt.language = Some(computer.language.clone());
    }
    out.daemon_patch = Some(json!({ "features": { "dictation": { "enabled": true, "stt": patch } } }));
}

fn describe(model: &LocalSpeechModel, device: Option<&str>) -> String {
    let place = match device {
        Some("cpu") => "Runs on the CPU",
        _ if !runs_on_graphics(model) => "Runs on the CPU",
        Some("gpu") => "Runs on the graphics card",
        _ => "Runs on the graphics card, or on the CPU without one",
    };
    format!("{} · {} · {place}", format_languages_short(&model.languages), format_model_size(model.download_size_bytes))
}

/// The model in use with its state, and a better one if there is one.
fn show_model(
    ui: &mut Ui,
    p: &Palette,
    config: &mut DaemonConfig,
    models: &voice_settings::VoiceModelsState,
    computer: &Computer,
    out: &mut VoiceOutcome,
) {
    let is_locked = locks_model(config);
    let Some(stt) = config.features.as_ref().map(|features| features.dictation.stt.clone()) else { return };
    row_rule(ui, p);
    if stt.provider != "local" {
        let name = if stt.provider == "openai" { "OpenAI" } else { &stt.provider };
        let detail = if stt.has_api_key || stt.has_custom_base_url == Some(true) {
            "Transcribes on a server."
        } else {
            "Needs an API key. Add it in the advanced settings."
        };
        setting_row(ui, p, name, detail, |_| {});
        return;
    }
    let current = local_model(&models.models, &stt);
    let best = best_setup(&models.models, &computer.language, computer.graphics).map(|(model, _)| model);
    let Some(model) = current else {
        let detail = match (&models.error, best) {
            (Some(error), _) => error.clone(),
            (None, _) if !models.loaded => "Loading models…".to_owned(),
            (None, Some(_)) => "The chosen model is not available on this computer.".to_owned(),
            (None, None) => "This computer has no models for dictation.".to_owned(),
        };
        setting_row(ui, p, "No model", &detail, |ui| {
            let picks = best.is_some() && !is_locked;
            if picks && TextButton::new(ButtonKind::Secondary, "Pick the best").show(ui, p).clicked() {
                apply_best(config, &models.models, computer, out);
            }
        });
        return;
    };
    let detail = model.error.clone().unwrap_or_else(|| describe(model, stt.device.as_deref()));
    setting_row(ui, p, &model.label, &detail, |ui| match model.status.as_str() {
        "installed" => {
            badge(ui, p, Tone::Success, "Ready");
        }
        "extracting" => {
            badge(ui, p, Tone::Info, "Unpacking");
        }
        "downloading" => {
            let percent = match (model.received_bytes, model.total_bytes) {
                (Some(got), Some(all)) if all > 0 => format!("Downloading {}%", (got.saturating_mul(100) / all).min(100)),
                _ => "Downloading".to_owned(),
            };
            badge(ui, p, Tone::Info, &percent);
        }
        status => {
            let label = if status == "failed" { "Retry" } else { "Download" };
            if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                out.action = Some(VoiceAction::DownloadModel(model.id.clone()));
            }
        }
    });
    if let Some(better) = best.filter(|best| best.id != model.id && !is_locked && !model.is_busy()) {
        row_rule(ui, p);
        let detail = format!("Recommended for this computer. {}.", describe(better, None));
        setting_row(ui, p, &better.label, &detail, |ui| {
            let resp = TextButton::new(ButtonKind::Secondary, "Use").show(ui, p);
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Use {}", better.label))
            });
            if resp.clicked() {
                apply_best(config, &models.models, computer, out);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SpeechFeatures;

    fn model(id: &str, runtime: &str, languages: &[&str]) -> LocalSpeechModel {
        LocalSpeechModel {
            id: id.into(),
            kind: "stt".into(),
            runtime: Some(runtime.into()),
            label: id.into(),
            languages: languages.iter().map(|&language| language.to_owned()).collect(),
            status: "not_installed".into(),
            ..LocalSpeechModel::default()
        }
    }

    fn catalog() -> Vec<LocalSpeechModel> {
        let mut english = model("parakeet-tdt-0.6b-v2-int8", "sherpa-onnx", &["en"]);
        english.is_default = true;
        vec![
            english,
            model("parakeet-tdt-0.6b-v3-int8", "sherpa-onnx", &["en", "de", "bg"]),
            model("whisper", "sherpa-onnx", &["en", "sw"]),
            model("gguf-cohere-transcribe-2.0-nano-q8", "transcribe-cpp", &["en", "de", "ja"]),
            model("gguf-nemotron-3.5-asr-streaming-0.6b-q8", "transcribe-cpp", &["en", "pt-BR"]),
        ]
    }

    fn computer(language: &str, graphics: bool) -> Computer {
        Computer { language: language.into(), graphics }
    }

    #[test]
    fn the_best_model_speaks_the_language_and_fits_the_computer() {
        let models = catalog();
        let best = |language, graphics| best_setup(&models, language, graphics).map(|(model, device)| (model.id.as_str(), device));
        assert_eq!(best("en", true), Some(("gguf-cohere-transcribe-2.0-nano-q8", "gpu")));
        assert_eq!(best("en", false), Some(("parakeet-tdt-0.6b-v2-int8", "cpu")));
        assert_eq!(best("de", false), Some(("parakeet-tdt-0.6b-v3-int8", "cpu")));
        assert_eq!(best("bg", true), Some(("parakeet-tdt-0.6b-v3-int8", "cpu")));
        assert_eq!(best("ja", false), Some(("gguf-cohere-transcribe-2.0-nano-q8", "auto")));
        assert_eq!(best("pt", false), Some(("gguf-nemotron-3.5-asr-streaming-0.6b-q8", "auto")));
        assert_eq!(best("sw", true), Some(("whisper", "cpu")));
        // The daemon's own choice is better than none.
        assert_eq!(best("xx", false), Some(("parakeet-tdt-0.6b-v2-int8", "cpu")));
        assert_eq!(best_setup(&[], "en", true), None);
    }

    #[test]
    fn turning_dictation_on_picks_a_model_and_downloads_it() {
        let mut config = DaemonConfig { features: Some(SpeechFeatures::default()), ..DaemonConfig::default() };
        config.features.as_mut().unwrap().dictation.stt.provider = "local".into();
        let mut out = VoiceOutcome::default();
        turn(&mut config, &catalog(), &computer("de", true), true, &mut out);
        let stt = json!({
            "provider": "local", "model": "gguf-cohere-transcribe-2.0-nano-q8", "device": "gpu", "language": "de",
        });
        assert_eq!(out.daemon_patch, Some(json!({ "features": { "dictation": { "enabled": true, "stt": stt } } })));
        assert_eq!(out.action, Some(VoiceAction::DownloadModel("gguf-cohere-transcribe-2.0-nano-q8".into())));
        let dictation = &config.features.as_ref().unwrap().dictation;
        assert!(dictation.enabled);
        assert_eq!(dictation.stt.model.as_deref(), Some("gguf-cohere-transcribe-2.0-nano-q8"));
    }

    #[test]
    fn a_setup_that_works_or_is_locked_stays() {
        let only_switch = Some(json!({ "features": { "dictation": { "enabled": true } } }));
        let with = |provider: &str| {
            let mut config = DaemonConfig { features: Some(SpeechFeatures::default()), ..DaemonConfig::default() };
            config.features.as_mut().unwrap().dictation.stt.provider = provider.into();
            config
        };
        let turned_on = |mut config: DaemonConfig, models: &[LocalSpeechModel]| {
            let mut out = VoiceOutcome::default();
            turn(&mut config, models, &computer("en", true), true, &mut out);
            (out.daemon_patch, out.action)
        };
        let mut installed = catalog();
        installed[0].status = "installed".into();
        assert_eq!(turned_on(with("local"), &installed), (only_switch.clone(), None));
        assert_eq!(turned_on(with("openai"), &catalog()), (only_switch.clone(), None));
        let mut locked = with("local");
        locked.env_overrides.insert("features.dictation.stt.model".into(), "PASEO_DICTATION_LOCAL_STT_MODEL".into());
        assert_eq!(turned_on(locked, &catalog()), (only_switch, None));
    }

    #[test]
    fn the_model_in_use_offers_its_download() {
        let texts = |status: &str| {
            let mut config = DaemonConfig { features: Some(SpeechFeatures::default()), ..DaemonConfig::default() };
            config.features.as_mut().unwrap().dictation.stt.provider = "local".into();
            let mut models = voice_settings::VoiceModelsState { models: catalog(), loaded: true, ..Default::default() };
            models.models[0].status = status.into();
            let (ctx, state) = crate::ui::tests::test_ctx_and_state();
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let computer = computer("en", false);
                show_model(ui, &state.palette, &mut config, &models, &computer, &mut VoiceOutcome::default());
            });
            out.textures_delta.clear();
            let text = |shape: egui::epaint::ClippedShape| match shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            };
            out.shapes.into_iter().filter_map(text).collect::<Vec<_>>()
        };
        for (status, shown) in [("not_installed", "Download"), ("failed", "Retry"), ("installed", "Ready")] {
            let texts = texts(status);
            assert!(texts.iter().any(|text| text == shown), "{status}: {texts:?}");
        }
    }

    #[test]
    fn a_locale_names_a_language() {
        let language = |locale| language_of(locale);
        assert_eq!(language("de_DE.UTF-8").as_deref(), Some("de"));
        assert_eq!(language("pt-BR").as_deref(), Some("pt"));
        assert_eq!(language("en").as_deref(), Some("en"));
        for none in ["C", "C.UTF-8", "POSIX", ""] {
            assert_eq!(language(none), None, "{none}");
        }
    }
}
