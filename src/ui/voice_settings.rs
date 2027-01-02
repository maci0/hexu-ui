//! Voice and transcription settings managed by the connected daemon.

use crate::config::AppConfig;
use crate::display::single_line_summary;
use crate::icons::Icon;
use crate::protocol::{
    DaemonConfig, LocalSpeechModel, SpeechSttSettings, SpeechTtsSettings,
};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::daemon_settings;
use crate::ui::settings::{
    field_label, row_rule, section_gap, section_heading, setting_row, setting_row_with,
};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, MenuRow, SelectStyle, TextButton, Tone, badge,
    cached_no_wrap_galley, card, confirm_dialog, confirm_removal, loading_row, menu_row, muted,
    notice, paint_focus_ring, paint_hairline, paint_hover, paint_radio, paint_truncated_text,
    pointer_in, row_galley_top, segmented_control, select, text_field, toggle_switch, tooltip,
    truncated_galley, wrapped_galley,
};
use egui::{Align, CornerRadius, Pos2, Rect, ScrollArea, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use crate::time::{Duration, Instant};

const DOWNLOAD_POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Catalogs larger than this use a virtualized scroll list so work scales with visible rows.
const LOCAL_MODELS_INLINE: usize = 12;
const DEFAULT_OPENAI_OFFICIAL_STT_MODEL: &str = "gpt-transcribe";
const DEFAULT_OPENAI_CUSTOM_STT_MODEL: &str = "whisper-1";
const DEFAULT_OPENAI_TTS_MODEL: &str = "tts-1";
const DEFAULT_OPENAI_VOICE: &str = "alloy";
const OPENAI_TTS_MODELS: &[&str] = &["tts-1", "tts-1-hd", "gpt-4o-mini-tts"];
const OPENAI_VOICES: &[&str] = &[
    "alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer",
];

const COHERE: &str = "gguf-cohere-transcribe-2.0-nano-q8";
const PARAKEET_ENGLISH: &str = "parakeet-tdt-0.6b-v2-int8";
const PARAKEET_EUROPEAN: &str = "parakeet-tdt-0.6b-v3-int8";
const NEMOTRON: &str = "gguf-nemotron-3.5-asr-streaming-0.6b-q8";

fn control_radius(p: &Palette) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    }
}

struct RecommendedSetup {
    scenario: &'static str,
    summary: &'static str,
    model_id: &'static str,
    device: &'static str,
}

const RECOMMENDED_SETUPS: &[RecommendedSetup] = &[
    RecommendedSetup {
        scenario: "Best overall (GPU)",
        summary: "Cohere 2.0 Nano · 14 languages, no errors in the noise test, ~225× real time on a GPU.",
        model_id: COHERE,
        device: "gpu",
    },
    RecommendedSetup {
        scenario: "Fastest English (GPU)",
        summary: "Parakeet v2 (GGUF) · English, no errors in the noise test down to −5 dB, ~245× real time.",
        model_id: "gguf-parakeet-tdt-0.6b-v2-q8",
        device: "gpu",
    },
    RecommendedSetup {
        scenario: "Best English (CPU only)",
        summary: "Parakeet v2 (sherpa-onnx) · no errors in the noise test, ~11–14× real time without a GPU.",
        model_id: PARAKEET_ENGLISH,
        device: "cpu",
    },
    RecommendedSetup {
        scenario: "Fastest lightweight (CPU)",
        summary: "Moonshine Streaming Medium · 296 MB, starts cold in ~31 ms, ~18× real time on CPU.",
        model_id: "gguf-moonshine-streaming-medium-q8",
        device: "cpu",
    },
    RecommendedSetup {
        scenario: "European multilingual (CPU)",
        summary: "Parakeet v3 (sherpa-onnx) · 25 European languages, auto-detected, ~18× real time on CPU.",
        model_id: PARAKEET_EUROPEAN,
        device: "cpu",
    },
    RecommendedSetup {
        scenario: "Multilingual streaming (40 locales)",
        summary: "Nemotron 3.5 Streaming (GGUF) · 40 locales, 5.5× faster than ONNX on CPU, GPU too.",
        model_id: NEMOTRON,
        device: "auto",
    },
];

/// The model to dictate `language` with, of those that the daemon offers, and the device to run it
/// on. `graphics` tells that its computer has a graphics card.
pub(super) fn best_setup<'a>(
    models: &'a [LocalSpeechModel],
    language: &str,
    graphics: bool,
) -> Option<(&'a LocalSpeechModel, &'static str)> {
    // The best first, as measured in docs/research/transcription-benchmark.md.
    const CHOICES: [(&str, bool); 5] =
        [(COHERE, true), (PARAKEET_ENGLISH, false), (PARAKEET_EUROPEAN, false), (COHERE, false), (NEMOTRON, false)];
    let speaks = |model: &&LocalSpeechModel| {
        model.kind == "stt" && model.languages.iter().any(|known| known.split('-').next() == Some(language))
    };
    let mut choices = CHOICES.iter().filter(|(_, needs_graphics)| graphics || !needs_graphics);
    let model = choices
        .find_map(|(id, _)| models.iter().filter(speaks).find(|model| model.id == *id))
        .or_else(|| models.iter().find(speaks))
        .or_else(|| models.iter().find(|model| model.kind == "stt" && model.is_default))?;
    let device = match (runs_on_graphics(model), graphics) {
        (false, _) => "cpu",
        (true, true) => "gpu",
        (true, false) => "auto",
    };
    Some((model, device))
}

/// Whether the engine of `model` can use a graphics card.
pub(super) fn runs_on_graphics(model: &LocalSpeechModel) -> bool {
    model.runtime.as_deref() == Some("transcribe-cpp")
}

/// The model that `stt` uses on the daemon's computer.
pub(super) fn local_model<'a>(models: &'a [LocalSpeechModel], stt: &SpeechSttSettings) -> Option<&'a LocalSpeechModel> {
    let chosen = stt.model.as_deref().filter(|id| !id.is_empty());
    models.iter().find(|m| m.kind == "stt" && chosen.map_or(m.is_default, |id| id == m.id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderChoice {
    Local,
    OpenAi,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RuntimeFilter {
    #[default]
    All,
    SherpaOnnx,
    TranscribeCpp,
}

impl RuntimeFilter {
    fn matches(self, runtime: Option<&str>) -> bool {
        let effective = runtime.unwrap_or("sherpa-onnx");
        match self {
            Self::All => true,
            Self::SherpaOnnx => effective == "sherpa-onnx",
            Self::TranscribeCpp => effective == "transcribe-cpp",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DeviceChoice {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

impl DeviceChoice {
    fn from_opt(device: Option<&str>) -> Self {
        match device.map(str::trim) {
            Some("gpu") => Self::Gpu,
            Some("cpu") => Self::Cpu,
            _ => Self::Auto,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

impl ProviderChoice {
    fn from_str(provider: &str) -> Option<Self> {
        match provider {
            "local" => Some(Self::Local),
            "openai" => Some(Self::OpenAi),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
        }
    }
}

/// Daemon local speech model catalog and polling state.
#[derive(Clone, Debug, Default)]
pub struct VoiceModelsState {
    pub models: Vec<LocalSpeechModel>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub last_poll: Option<Instant>,
}

impl VoiceModelsState {
    /// Loads the catalog on the first visit, and again and again while a model downloads or unpacks.
    pub(super) fn refresh(&mut self, ctx: &egui::Context) -> Option<VoiceAction> {
        let now = Instant::now();
        let is_first = !self.loaded;
        if !is_first {
            if !self.models.iter().any(LocalSpeechModel::is_busy) {
                return None;
            }
            crate::pane::changes_in_duration(DOWNLOAD_POLL_INTERVAL);
            ctx.request_repaint_after(DOWNLOAD_POLL_INTERVAL);
        }
        let is_due = |at: Instant| now.saturating_duration_since(at) >= DOWNLOAD_POLL_INTERVAL;
        if self.loading || !is_first && !self.last_poll.is_none_or(is_due) {
            return None;
        }
        self.loading = true;
        self.last_poll = Some(now);
        Some(VoiceAction::RefreshModels)
    }
}

/// Unsaved form drafts for Voice settings fields.
#[derive(Clone, Debug, Default)]
pub struct VoiceDrafts {
    pub dictation: SiteDraft,
    pub voice_stt: SiteDraft,
    pub voice_tts: SiteDraft,
    pub custom_term_input: String,
    runtime_filter: RuntimeFilter,
    deleting_model: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SiteDraft {
    synced_key: String,
    language: String,
    api_key: String,
    clear_api_key: bool,
    base_url: String,
    model: String,
    voice: String,
}

impl SiteDraft {
    fn sync_stt(&mut self, site: &SpeechSttSettings, is_custom_base_url: bool) {
        let model = resolve_openai_stt_model(site.model.as_deref(), is_custom_base_url);
        let key = format!(
            "stt|{}|{}|{}|{}|{}|{is_custom_base_url}",
            site.provider,
            site.model.as_deref().unwrap_or(""),
            site.language.as_deref().unwrap_or(""),
            site.base_url.as_deref().unwrap_or(""),
            site.has_api_key,
        );
        if self.synced_key != key {
            self.synced_key = key;
            self.language = site.language.clone().unwrap_or_default();
            self.api_key.clear();
            self.clear_api_key = false;
            self.base_url = site.base_url.clone().unwrap_or_default();
            self.model = model;
            self.voice.clear();
        }
    }

    fn sync_tts(&mut self, site: &SpeechTtsSettings) {
        let key = format!(
            "tts|{}|{}|{}|{}|{}",
            site.provider,
            site.model.as_deref().unwrap_or(""),
            site.base_url.as_deref().unwrap_or(""),
            site.has_api_key,
            site.voice.as_deref().unwrap_or(""),
        );
        if self.synced_key != key {
            self.synced_key = key;
            self.language.clear();
            self.api_key.clear();
            self.clear_api_key = false;
            self.base_url = site.base_url.clone().unwrap_or_default();
            self.model = site
                .model
                .clone()
                .unwrap_or_else(|| DEFAULT_OPENAI_TTS_MODEL.to_owned());
            self.voice = site
                .voice
                .clone()
                .unwrap_or_else(|| DEFAULT_OPENAI_VOICE.to_owned());
        }
    }
}

pub struct VoiceView<'a> {
    pub connected: bool,
    pub supported: bool,
    pub config: Option<&'a mut DaemonConfig>,
    pub models: &'a mut VoiceModelsState,
    pub drafts: &'a mut VoiceDrafts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceAction {
    RefreshModels,
    DownloadModel(String),
    DeleteModel(String),
}

#[derive(Clone, Debug, Default)]
pub struct VoiceOutcome {
    pub daemon_patch: Option<Value>,
    pub action: Option<VoiceAction>,
}

/// Renders local context biasing controls for Settings -> Voice (persisted in `AppConfig`).
/// Returns `true` when any setting changed.
pub fn show_context_biasing_settings(
    ui: &mut Ui,
    config: &mut AppConfig,
    drafts: &mut VoiceDrafts,
    p: &Palette,
) -> bool {
    let mut changed = false;
    section_heading(
        ui,
        p,
        "Context biasing",
        "Improve voice dictation accuracy for workspace names, open files, active agents, and custom terms.",
    );
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Bias dictation with workspace context",
            "Uses in-memory workspace names, branch segments, open files, active agents, and domain vocabulary to rescore final transcripts.",
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if config.dictation_context_biasing {
                    badge(ui, p, Tone::Success, "Active");
                } else {
                    badge(ui, p, Tone::Neutral, "Off");
                }
                changed |= toggle_switch(
                    ui,
                    p,
                    &mut config.dictation_context_biasing,
                    "Bias dictation with workspace context",
                );
            },
        );
        row_rule(ui, p);
        field_label(ui, p, "Custom vocabulary");
        ui.add(
            egui::Label::new(muted(
                p,
                "Add project names, acronyms, or filenames separated by commas (up to 64 terms).",
            ))
            .wrap(),
        );
        ui.add_space(8.0);

        let mut submit_terms = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let field_w = (ui.available_width() - ui_row(76.0))
                .min(ui_row(420.0))
                .max(80.0);
            let field = text_field(
                ui,
                p,
                "dictation_custom_terms_input",
                &mut drafts.custom_term_input,
                "e.g. hexu, Porffor, sidebar.rs",
                field_w,
                FieldStyle::default(),
            );
            let enter_pressed =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let add_enabled = !drafts.custom_term_input.trim().is_empty()
                && config.dictation_custom_terms.len()
                    < crate::dictation::context_bias::MAX_CUSTOM_TERMS;
            let add_clicked = ui
                .add_enabled_ui(add_enabled, |ui| {
                    TextButton::new(ButtonKind::Secondary, "Add")
                        .show(ui, p)
                        .clicked()
                })
                .inner;
            if (enter_pressed && add_enabled) || add_clicked {
                submit_terms = true;
            }
        });

        if submit_terms {
            let mut merged = config.dictation_custom_terms.clone();
            merged.extend(crate::dictation::context_bias::parse_custom_terms_input(
                &drafts.custom_term_input,
            ));
            let next = crate::dictation::context_bias::sanitize_custom_terms(&merged);
            if next != config.dictation_custom_terms {
                config.dictation_custom_terms = next;
                changed = true;
            }
            drafts.custom_term_input.clear();
        }

        if !config.dictation_custom_terms.is_empty() {
            ui.add_space(10.0);
            let mut remove_idx: Option<usize> = None;
            let max_chip_w = ui.available_width().max(40.0);
            let rounding = control_radius(p);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                let font = ui_font(Weight::Medium, 12.0);
                for (idx, term) in config.dictation_custom_terms.iter().enumerate() {
                    let chip_text = format!("{term}  ×");
                    let galley = truncated_galley(
                        ui.painter(),
                        &chip_text,
                        font.clone(),
                        p.foreground,
                        (max_chip_w - 16.0).max(24.0),
                    );
                    let size = Vec2::new((galley.size().x + 16.0).min(max_chip_w), ui_row(24.0));
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    crate::render_cache::record_widget(&response);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Remove custom term {term}"),
                        )
                    });
                    let hot = response.hovered() || response.has_focus();
                    ui.painter().rect(
                        rect,
                        rounding,
                        p.surface2,
                        egui::Stroke::new(1.0, p.border),
                        egui::StrokeKind::Inside,
                    );
                    paint_hover(ui, p, response.id, rect, rounding, hot);
                    paint_focus_ring(ui, p, rect, &response);
                    let text_pos = Pos2::new(
                        rect.min.x + 8.0,
                        row_galley_top(ui.painter(), rect.center().y, &galley),
                    );
                    ui.painter().galley(text_pos, galley, p.foreground);
                    let clicked = response.clicked();
                    tooltip(response, p, &format!("Remove “{term}”"), None);
                    if clicked {
                        remove_idx = Some(idx);
                    }
                }
            });
            if let Some(idx) = remove_idx {
                config.dictation_custom_terms.remove(idx);
                changed = true;
            }
            ui.add_space(6.0);
            ui.with_layout(
                egui::Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.label(muted(
                        p,
                        format!(
                            "{} of {} custom terms",
                            config.dictation_custom_terms.len(),
                            crate::dictation::context_bias::MAX_CUSTOM_TERMS
                        ),
                    ));
                    let asking = ui.id().with("clear_custom_terms");
                    if ui.data(|d| d.get_temp::<bool>(asking)).unwrap_or(false) {
                        if let Some(clear) = confirm_removal(ui, p, "Clear terms") {
                            ui.data_mut(|d| d.remove::<bool>(asking));
                            if clear {
                                config.dictation_custom_terms.clear();
                                changed = true;
                            }
                        }
                    } else if TextButton::new(ButtonKind::Ghost, "Clear all")
                        .show(ui, p)
                        .clicked()
                    {
                        ui.data_mut(|d| d.insert_temp(asking, true));
                    }
                },
            );
        }
    });
    changed
}

/// Renders local audio behavior toggles for Settings -> Voice (persisted in `AppConfig`).
/// Returns `true` when any setting changed.
pub fn show_audio_settings(ui: &mut Ui, config: &mut AppConfig, p: &Palette) -> bool {
    let mut changed = false;
    section_heading(
        ui,
        p,
        "Audio",
        "Control how this app handles system sound during dictation.",
    );
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Mute system audio while dictating",
            "Mute the speakers while recording and restore them afterwards.",
            |ui| {
                changed |= toggle_switch(
                    ui,
                    p,
                    &mut config.mute_output_while_dictating,
                    "Mute system audio while dictating",
                );
            },
        );
    });
    changed
}

/// Renders Settings → Voice and returns any daemon config patch or local model action.
pub fn show(
    ui: &mut Ui,
    p: &Palette,
    config: &mut AppConfig,
    voice: VoiceView<'_>,
) -> VoiceOutcome {
    dictation_heading(ui, p);
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Review before sending",
            "Keep what you say to the Manager (Ctrl+Space) or while holding Space as a draft.",
            |ui| {
                toggle_switch(ui, p, &mut config.review_manager_dictation_before_send, "Review before sending");
            },
        );
    });
    ui.add_space(12.0);
    show_controls(ui, p, voice, false)
}

fn dictation_heading(ui: &mut Ui, p: &Palette) {
    section_heading(ui, p, "Dictation", "Speech to text for the message box, the Manager and Vibe Mode.");
}

/// The controls of dictation, and those of voice mode unless `in_setup`. The setup wizard has the
/// switch for dictation and the chosen model above them.
pub(super) fn show_controls(ui: &mut Ui, p: &Palette, voice: VoiceView<'_>, in_setup: bool) -> VoiceOutcome {
    let mut out = VoiceOutcome::default();
    let VoiceView {
        connected,
        supported,
        config,
        models,
        drafts,
    } = voice;

    let Some(config) = config else {
        daemon_settings::show_missing(ui, p, connected);
        return out;
    };

    if !supported || config.features.is_none() {
        notice(
            ui,
            p,
            Icon::Info,
            Tone::Info,
            "This daemon has no voice settings. Update the daemon to set them up here.",
        );
        return out;
    }

    out.action = models.refresh(ui.ctx());

    let env_overrides = config.env_overrides.clone();
    let features = config.features.as_mut().expect("checked above");

    if in_setup {
        dictation_heading(ui, p);
    } else {
        let stt = &features.dictation.stt;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if features.dictation.enabled {
                badge(ui, p, Tone::Success, "Dictation on");
            } else {
                badge(ui, p, Tone::Neutral, "Dictation off");
            }
            if stt.provider == "local" {
                let (tone, status) = match local_model(&models.models, stt).map(|m| m.status.as_str()) {
                    Some("installed") => (Tone::Success, "Local model ready"),
                    Some("downloading") => (Tone::Info, "Downloading model"),
                    Some("extracting") => (Tone::Info, "Extracting model"),
                    Some("failed") => (Tone::Danger, "Model download failed"),
                    None if models.loading => (Tone::Info, "Checking local model"),
                    None if models.error.is_some() => (Tone::Danger, "Could not load models"),
                    None => (Tone::Warning, "Model unavailable"),
                    _ => (Tone::Warning, "Download required"),
                };
                badge(ui, p, tone, status);
            } else if stt.provider == "openai" {
                badge(ui, p, Tone::Info, "OpenAI compatible");
            }
        });
        ui.add_space(10.0);
    }
    card(ui, p, |ui| {
        if !in_setup {
            let enabled_env = env_overrides.get("features.dictation.enabled");
            let hint = enabled_env
                .map(|v| format!("Set by {v}"))
                .unwrap_or_else(|| "Use the microphone to dictate prompts.".to_owned());
            setting_row(ui, p, "Enable dictation", &hint, |ui| {
                ui.add_enabled_ui(enabled_env.is_none(), |ui| {
                    if toggle_switch(ui, p, &mut features.dictation.enabled, "Enable dictation") {
                        out.daemon_patch = Some(json!({
                            "features": { "dictation": { "enabled": features.dictation.enabled } }
                        }));
                    }
                });
            });
            row_rule(ui, p);
        }
        show_stt_provider_row(
            ui,
            p,
            "features.dictation.stt",
            &mut features.dictation.stt,
            &env_overrides,
            &mut out,
            |provider| json!({ "features": { "dictation": { "stt": { "provider": provider } } } }),
        );

        match features.dictation.stt.provider.as_str() {
            "local" => {
                row_rule(ui, p);
                let cpu_only = cpu_only_model(&models.models, features.dictation.stt.model.as_deref());
                show_local_device_row(
                    ui,
                    p,
                    "features.dictation.stt",
                    &mut features.dictation.stt,
                    &env_overrides,
                    cpu_only,
                    &mut out,
                    |device| {
                        json!({
                            "features": {
                                "dictation": { "stt": { "provider": "local", "device": device } }
                            }
                        })
                    },
                );
                row_rule(ui, p);
                show_local_language_row(
                    ui,
                    p,
                    "dictation_local_lang",
                    "features.dictation.stt",
                    &mut features.dictation.stt,
                    &env_overrides,
                    &mut drafts.dictation,
                    &mut out,
                    |language| {
                        json!({
                            "features": {
                                "dictation": { "stt": { "provider": "local", "language": language } }
                            }
                        })
                    },
                );
            }
            "openai" => {
                row_rule(ui, p);
                show_openai_stt_fields(
                    ui,
                    p,
                    "dictation_openai",
                    "features.dictation.stt",
                    &mut features.dictation.stt,
                    &env_overrides,
                    &mut drafts.dictation,
                    &mut out,
                    |site_patch| json!({ "features": { "dictation": { "stt": site_patch } } }),
                );
            }
            other => {
                row_rule(ui, p);
                notice(
                    ui,
                    p,
                    Icon::Info,
                    Tone::Neutral,
                    &format!("Dictation uses an unrecognized provider: {other}."),
                );
            }
        }
    });

    if features.dictation.stt.provider == "local" {
        let model_env = env_overrides.get("features.dictation.stt.model");
        let device_env = env_overrides.get("features.dictation.stt.device");
        let saved_dictation_model = features.dictation.stt.model.clone();
        let saved_dictation_device = features.dictation.stt.device.clone();
        show_recommended_setups(
            ui,
            p,
            saved_dictation_model.as_deref(),
            saved_dictation_device.as_deref(),
            model_env.is_some() || device_env.is_some(),
            &models.models,
            &mut out,
            |model_id, device| {
                features.dictation.stt.model = Some(model_id.to_owned());
                features.dictation.stt.device = Some(device.to_owned());
                json!({
                    "features": {
                        "dictation": {
                            "stt": {
                                "provider": "local",
                                "model": model_id,
                                "device": device
                            }
                        }
                    }
                })
            },
        );
        if in_setup {
            ui.add_space(12.0);
            ui.add(egui::Label::new(muted(p, "All models are in Settings → Voice.")).wrap());
            return out;
        }
        section_gap(ui);
        let subtitle = model_env
            .map(|v| format!("Locked by {v}. sherpa-onnx runs on the CPU, transcribe.cpp on a GPU or CPU."))
            .unwrap_or_else(|| {
                "sherpa-onnx: ONNX on CPU. transcribe.cpp: GGUF on CPU or a Vulkan or Metal GPU."
                    .to_owned()
            });
        section_heading(ui, p, "Local transcription model", &subtitle);
        let saved_dictation_model = features.dictation.stt.model.clone();
        show_local_model_catalog(
            ui,
            p,
            "stt",
            saved_dictation_model.as_deref(),
            model_env.is_some(),
            &mut drafts.runtime_filter,
            &mut drafts.deleting_model,
            models,
            &mut out,
            |model_id| {
                features.dictation.stt.model = Some(model_id.to_owned());
                json!({
                    "features": {
                        "dictation": { "stt": { "provider": "local", "model": model_id } }
                    }
                })
            },
        );
    }

    if in_setup {
        return out;
    }

    // -----------------------------------------------------------------------
    // 2. Voice mode (optional hands-free STT + TTS)
    // -----------------------------------------------------------------------
    section_gap(ui);
    section_heading(
        ui,
        p,
        "Voice mode",
        "Hands-free spoken conversation with agents on this daemon.",
    );
    card(ui, p, |ui| {
        let enabled_env = env_overrides.get("features.voiceMode.enabled");
        let hint = enabled_env
            .map(|v| format!("Set by {v}"))
            .unwrap_or_else(|| "Talk with an agent and hear its replies. The daemon downloads the voice models once this is on.".to_owned());
        setting_row(ui, p, "Enable voice mode", &hint, |ui| {
            ui.add_enabled_ui(enabled_env.is_none(), |ui| {
                if toggle_switch(ui, p, &mut features.voice_mode.enabled, "Enable voice mode") {
                    out.daemon_patch = Some(json!({
                        "features": { "voiceMode": { "enabled": features.voice_mode.enabled } }
                    }));
                }
            });
        });

        row_rule(ui, p);
        show_stt_provider_row(
            ui,
            p,
            "features.voiceMode.stt",
            &mut features.voice_mode.stt,
            &env_overrides,
            &mut out,
            |provider| json!({ "features": { "voiceMode": { "stt": { "provider": provider } } } }),
        );

        match features.voice_mode.stt.provider.as_str() {
            "local" => {
                row_rule(ui, p);
                show_local_model_select_row(
                    ui,
                    p,
                    "voice_mode_stt_model",
                    "Listening model",
                    "features.voiceMode.stt.model",
                    "stt",
                    &mut features.voice_mode.stt.model,
                    &env_overrides,
                    &models.models,
                    &mut out,
                    |id| {
                        json!({
                            "features": {
                                "voiceMode": { "stt": { "provider": "local", "model": id } }
                            }
                        })
                    },
                );
                row_rule(ui, p);
                let cpu_only = cpu_only_model(&models.models, features.voice_mode.stt.model.as_deref());
                show_local_device_row(
                    ui,
                    p,
                    "features.voiceMode.stt",
                    &mut features.voice_mode.stt,
                    &env_overrides,
                    cpu_only,
                    &mut out,
                    |device| {
                        json!({
                            "features": {
                                "voiceMode": { "stt": { "provider": "local", "device": device } }
                            }
                        })
                    },
                );
                row_rule(ui, p);
                show_local_language_row(
                    ui,
                    p,
                    "voice_mode_local_lang",
                    "features.voiceMode.stt",
                    &mut features.voice_mode.stt,
                    &env_overrides,
                    &mut drafts.voice_stt,
                    &mut out,
                    |language| {
                        json!({
                            "features": {
                                "voiceMode": { "stt": { "provider": "local", "language": language } }
                            }
                        })
                    },
                );
            }
            "openai" => {
                row_rule(ui, p);
                show_openai_stt_fields(
                    ui,
                    p,
                    "voice_mode_openai_stt",
                    "features.voiceMode.stt",
                    &mut features.voice_mode.stt,
                    &env_overrides,
                    &mut drafts.voice_stt,
                    &mut out,
                    |site_patch| json!({ "features": { "voiceMode": { "stt": site_patch } } }),
                );
            }
            other => {
                row_rule(ui, p);
                notice(
                    ui,
                    p,
                    Icon::Info,
                    Tone::Neutral,
                    &format!("Voice listening uses an unrecognized provider: {other}."),
                );
            }
        }

        row_rule(ui, p);
        show_tts_provider_row(
            ui,
            p,
            &mut features.voice_mode.tts,
            &env_overrides,
            &mut out,
        );

        match features.voice_mode.tts.provider.as_str() {
            "local" => {
                row_rule(ui, p);
                show_local_model_select_row(
                    ui,
                    p,
                    "voice_mode_tts_model",
                    "Speaking voice",
                    "features.voiceMode.tts.model",
                    "tts",
                    &mut features.voice_mode.tts.model,
                    &env_overrides,
                    &models.models,
                    &mut out,
                    |id| {
                        json!({
                            "features": {
                                "voiceMode": { "tts": { "provider": "local", "model": id } }
                            }
                        })
                    },
                );
            }
            "openai" => {
                row_rule(ui, p);
                show_openai_tts_fields(
                    ui,
                    p,
                    &mut features.voice_mode.tts,
                    &env_overrides,
                    &mut drafts.voice_tts,
                    &mut out,
                );
            }
            other => {
                row_rule(ui, p);
                notice(
                    ui,
                    p,
                    Icon::Info,
                    Tone::Neutral,
                    &format!("Voice speaking uses an unrecognized provider: {other}."),
                );
            }
        }
    });

    out
}

#[allow(clippy::too_many_arguments)]
fn show_stt_provider_row(
    ui: &mut Ui,
    p: &Palette,
    site_path: &str,
    stt: &mut SpeechSttSettings,
    env_overrides: &BTreeMap<String, String>,
    out: &mut VoiceOutcome,
    build_patch: impl FnOnce(&str) -> Value,
) {
    let provider_env = env_overrides.get(&format!("{site_path}.provider"));
    let hint = provider_env
        .map(|v| format!("Set by {v}"))
        .unwrap_or_else(|| "Process audio on the daemon or send it to an OpenAI-compatible server.".to_owned());
    let title = if site_path.contains("dictation") {
        "Transcription provider"
    } else {
        "Listening provider"
    };
    setting_row(ui, p, title, &hint, |ui| {
        ui.add_enabled_ui(provider_env.is_none(), |ui| {
            let current = ProviderChoice::from_str(&stt.provider).unwrap_or(ProviderChoice::Local);
            let choices = [
                (ProviderChoice::Local, "Local"),
                (ProviderChoice::OpenAi, "OpenAI"),
            ];
            if let Some(next) = segmented_control(ui, p, &choices, current) {
                stt.provider = next.as_str().to_owned();
                out.daemon_patch = Some(build_patch(next.as_str()));
            }
        });
    });
}

fn show_tts_provider_row(
    ui: &mut Ui,
    p: &Palette,
    tts: &mut SpeechTtsSettings,
    env_overrides: &BTreeMap<String, String>,
    out: &mut VoiceOutcome,
) {
    let provider_env = env_overrides.get("features.voiceMode.tts.provider");
    let hint = provider_env
        .map(|v| format!("Set by {v}"))
        .unwrap_or_else(|| "Local ONNX voice or a custom OpenAI-compatible speech server.".to_owned());
    setting_row(ui, p, "Speaking provider", &hint, |ui| {
        ui.add_enabled_ui(provider_env.is_none(), |ui| {
            let current = ProviderChoice::from_str(&tts.provider).unwrap_or(ProviderChoice::Local);
            let choices = [
                (ProviderChoice::Local, "Local"),
                (ProviderChoice::OpenAi, "OpenAI-compatible"),
            ];
            if let Some(next) = segmented_control(ui, p, &choices, current) {
                tts.provider = next.as_str().to_owned();
                out.daemon_patch = Some(json!({
                    "features": { "voiceMode": { "tts": { "provider": next.as_str() } } }
                }));
            }
        });
    });
}

/// The name of the listening model in use, if it can only run on the CPU.
fn cpu_only_model<'a>(models: &'a [LocalSpeechModel], saved: Option<&str>) -> Option<&'a str> {
    let saved = saved.filter(|id| !id.is_empty());
    let used = |m: &&LocalSpeechModel| m.kind == "stt" && saved.map_or(m.is_default, |id| m.id == id);
    let model = models.iter().find(used)?;
    (model.runtime.as_deref().unwrap_or("sherpa-onnx") == "sherpa-onnx").then_some(model.label.as_str())
}

#[allow(clippy::too_many_arguments)]
fn show_local_device_row(
    ui: &mut Ui,
    p: &Palette,
    site_path: &str,
    stt: &mut SpeechSttSettings,
    env_overrides: &BTreeMap<String, String>,
    cpu_only: Option<&str>,
    out: &mut VoiceOutcome,
    build_patch: impl FnOnce(&str) -> Value,
) {
    if let Some(model) = cpu_only {
        let why = format!("{model} runs on sherpa-onnx, which only uses the CPU.");
        setting_row(ui, p, "Compute device", &why, |ui| {
            badge(ui, p, Tone::Neutral, "CPU");
        });
        return;
    }
    let device_env = env_overrides.get(&format!("{site_path}.device"));
    let hint = device_env
        .map(|v| format!("Set by {v}"))
        .unwrap_or_else(|| {
            "Runs transcribe.cpp (GGUF) models. sherpa-onnx always uses the CPU."
                .to_owned()
        });
    setting_row(ui, p, "Compute device", &hint, |ui| {
        ui.add_enabled_ui(device_env.is_none(), |ui| {
            let current = DeviceChoice::from_opt(stt.device.as_deref());
            let choices = [
                (DeviceChoice::Auto, "Auto"),
                (DeviceChoice::Gpu, "GPU"),
                (DeviceChoice::Cpu, "CPU"),
            ];
            if let Some(next) = segmented_control(ui, p, &choices, current) {
                stt.device = Some(next.as_str().to_owned());
                out.daemon_patch = Some(build_patch(next.as_str()));
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn show_local_language_row(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    site_path: &str,
    stt: &mut SpeechSttSettings,
    env_overrides: &BTreeMap<String, String>,
    draft: &mut SiteDraft,
    out: &mut VoiceOutcome,
    build_patch: impl FnOnce(Option<&str>) -> Value,
) {
    draft.sync_stt(stt, false);
    let lang_env = env_overrides.get(&format!("{site_path}.language"));
    let hint = lang_env
        .map(|v| format!("Set by {v}"))
        .unwrap_or_else(|| "Such as en or pt-BR. Leave blank to auto-detect.".to_owned());
    let saved = stt.language.clone().unwrap_or_default();
    let mut entered = false;
    setting_row(ui, p, "Language", &hint, |ui| {
        let field = ui.add_enabled_ui(lang_env.is_none(), |ui| {
            text_field(
                ui,
                p,
                id,
                &mut draft.language,
                "Auto-detect",
                ui.available_width().min(ui_row(120.0)),
                FieldStyle::default(),
            )
        });
        entered = field.inner.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    });
    let trimmed = draft.language.trim().to_owned();
    if lang_env.is_some() || trimmed == saved {
        return;
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if TextButton::new(ButtonKind::Primary, "Save").show(ui, p).clicked() || entered {
            let value = (!trimmed.is_empty()).then_some(trimmed.as_str());
            stt.language = value.map(ToOwned::to_owned);
            out.daemon_patch = Some(build_patch(value));
        }
        if TextButton::new(ButtonKind::Secondary, "Discard").show(ui, p).clicked() {
            draft.language = saved.clone();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_recommended_setups(
    ui: &mut Ui,
    p: &Palette,
    saved_model: Option<&str>,
    saved_device: Option<&str>,
    locked: bool,
    models: &[LocalSpeechModel],
    out: &mut VoiceOutcome,
    mut on_apply: impl FnMut(&str, &str) -> Value,
) {
    let available: Vec<&RecommendedSetup> = RECOMMENDED_SETUPS
        .iter()
        .filter(|preset| models.iter().any(|m| m.kind == "stt" && m.id == preset.model_id))
        .collect();
    if available.is_empty() {
        return;
    }

    section_gap(ui);
    let current_model = saved_model
        .filter(|id| !id.is_empty())
        .or_else(|| models.iter().find(|m| m.kind == "stt" && m.is_default).map(|m| m.id.as_str()));
    let current_device = saved_device.filter(|d| !d.is_empty()).unwrap_or("auto");

    section_heading(
        ui,
        p,
        "Recommended setups",
        "Tested combinations of engine, model and device for common computers.",
    );
    card(ui, p, |ui| {
        for (index, preset) in available.iter().enumerate() {
            if index > 0 {
                row_rule(ui, p);
            }
            let model_matches = current_model == Some(preset.model_id);
            let is_sherpa = !preset.model_id.starts_with("gguf-");
            let active = model_matches && (is_sherpa || current_device == preset.device);
            setting_row(ui, p, preset.scenario, preset.summary, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if active {
                    badge(ui, p, Tone::Success, "Active");
                } else {
                    ui.add_enabled_ui(!locked, |ui| {
                        let resp = TextButton::new(ButtonKind::Secondary, "Apply").show(ui, p);
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                !locked,
                                format!("Apply {}", preset.scenario),
                            )
                        });
                        if resp.clicked() {
                            out.daemon_patch = Some(on_apply(preset.model_id, preset.device));
                        }
                    });
                }
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_local_model_catalog(
    ui: &mut Ui,
    p: &Palette,
    kind: &str,
    saved_model: Option<&str>,
    locked: bool,
    filter: &mut RuntimeFilter,
    deleting_model: &mut Option<String>,
    models: &VoiceModelsState,
    out: &mut VoiceOutcome,
    mut build_patch: impl FnMut(&str) -> Value,
) {
    let all_kind_models: Vec<&LocalSpeechModel> = models
        .models
        .iter()
        .filter(|m| m.kind == kind)
        .collect();
    let has_multiple_runtimes = all_kind_models
        .iter()
        .any(|m| m.runtime.as_deref() == Some("transcribe-cpp"));

    card(ui, p, |ui| {
        if all_kind_models.is_empty() {
            if let Some(err) = &models.error {
                setting_row_with(
                    ui,
                    p,
                    (
                        "Could not load local models",
                        err.as_str(),
                        p.status_text(Tone::Danger.color(p), p.surface1),
                    ),
                    |ui| {
                        if TextButton::new(ButtonKind::Secondary, "Retry")
                            .show(ui, p)
                            .clicked()
                        {
                            out.action = Some(VoiceAction::RefreshModels);
                        }
                    },
                );
            } else if models.loading || !models.loaded {
                loading_row(ui, p, "Loading local models");
            } else {
                ui.add(egui::Label::new(muted(p, "No local models available on this daemon.")).wrap());
            }
            return;
        }

        if has_multiple_runtimes {
            setting_row(
                ui,
                p,
                "Engine filter",
                "Show models for sherpa-onnx (ONNX), transcribe.cpp (GGUF) or both.",
                |ui| {
                    let choices = [
                        (RuntimeFilter::All, "All"),
                        (RuntimeFilter::SherpaOnnx, "sherpa-onnx"),
                        (RuntimeFilter::TranscribeCpp, "transcribe.cpp"),
                    ];
                    if let Some(next) = segmented_control(ui, p, &choices, *filter) {
                        *filter = next;
                    }
                },
            );
            row_rule(ui, p);
        }

        let kind_models: Vec<&LocalSpeechModel> = all_kind_models
            .iter()
            .copied()
            .filter(|m| filter.matches(m.runtime.as_deref()))
            .collect();

        if kind_models.is_empty() {
            ui.add(egui::Label::new(muted(p, "No models match this engine filter.")).wrap());
            return;
        }

        let selected_id = saved_model
            .filter(|id| !id.is_empty())
            .or_else(|| all_kind_models.iter().find(|m| m.is_default).map(|m| m.id.as_str()));

        if kind_models.len() > LOCAL_MODELS_INLINE {
            let stacked = ui.available_width() < ui_row(600.0);
            let title_h = ui_row(CONTROL_HEIGHT);
            let controls_h = if stacked { title_h + 4.0 } else { 0.0 };
            let row_height = title_h + controls_h + ui_row(38.0) + 16.0;
            ScrollArea::vertical()
                .id_salt(("local_models_catalog", kind))
                .max_height(ui_row(460.0))
                .show_rows(ui, row_height, kind_models.len(), |ui, rows| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let first = rows.start;
                    for (offset, model) in kind_models[rows].iter().enumerate() {
                        let selected = selected_id == Some(model.id.as_str());
                        show_local_model_row(
                            ui,
                            p,
                            model,
                            selected,
                            locked,
                            deleting_model,
                            out,
                            &mut build_patch,
                            Some((row_height, first + offset > 0)),
                        );
                    }
                });
        } else {
            for (index, model) in kind_models.iter().enumerate() {
                if index > 0 {
                    row_rule(ui, p);
                }
                let selected = selected_id == Some(model.id.as_str());
                show_local_model_row(
                    ui,
                    p,
                    model,
                    selected,
                    locked,
                    deleting_model,
                    out,
                    &mut build_patch,
                    None,
                );
            }
        }
    });

    if let Some(target_id) = deleting_model.clone() {
        let Some(model) = all_kind_models
            .iter()
            .copied()
            .find(|m| m.id == target_id && !m.in_use && m.status == "installed")
        else {
            *deleting_model = None;
            return;
        };
        let label = single_line_summary(&model.label, 80);
        if let Some(confirmed) = confirm_dialog(
            ui.ctx(),
            p,
            "delete_speech_model",
            ui_row(420.0),
            "Delete local model?",
            |ui| {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        format!(
                            "Remove “{label}” from this daemon? You can download it again."
                        ),
                    ))
                    .wrap(),
                );
            },
            TextButton::new(ButtonKind::Danger, "Delete"),
        ) {
            *deleting_model = None;
            if confirmed {
                out.action = Some(VoiceAction::DeleteModel(model.id.clone()));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_local_model_row(
    ui: &mut Ui,
    p: &Palette,
    model: &LocalSpeechModel,
    selected: bool,
    locked: bool,
    deleting_model: &mut Option<String>,
    out: &mut VoiceOutcome,
    build_patch: &mut impl FnMut(&str) -> Value,
    virtualized: Option<(f32, bool)>,
) {
    // The first line has the name and the controls, the text below stands under the name.
    const INDENT: f32 = 24.0;
    let width = ui.available_width();
    let title_h = ui_row(CONTROL_HEIGHT);
    let small = ui_font(Weight::Regular, 12.0);
    let about = wrapped_galley(ui, &model.description, small.clone(), p.foreground_muted, (width - INDENT).max(40.0));
    let stacked = width < ui_row(600.0);
    let controls_h = if stacked { title_h + 4.0 } else { 0.0 };
    let rect = if let Some((row_height, top_rule)) = virtualized {
        let (_, outer) = ui.allocate_space(Vec2::new(width, row_height));
        if top_rule {
            paint_hairline(ui, p, Rect::from_min_size(outer.min, Vec2::new(width, 1.0)));
        }
        outer.shrink2(Vec2::new(0.0, 6.0))
    } else {
        let (_, outer) = ui.allocate_space(Vec2::new(width, title_h + controls_h + about.size().y));
        outer
    };
    let title_row = Rect::from_min_size(rect.min, Vec2::new(width, title_h));
    let select_id = ui.make_persistent_id(("voice_model_select", &model.id));
    let resp = ui.interact(rect, select_id, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hot = !locked && !selected && (resp.hovered() || resp.has_focus());
    let highlight_rect = if virtualized.is_some() {
        rect.expand2(Vec2::new(0.0, 2.0))
    } else {
        rect.expand2(Vec2::new(8.0, 6.0))
    };
    paint_hover(ui, p, select_id, highlight_rect, control_radius(p), hot);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, !locked, selected, model.label.as_str())
    });
    if resp.clicked() && !locked && !selected {
        out.daemon_patch = Some(build_patch(&model.id));
    }

    paint_focus_ring(ui, p, highlight_rect, &resp);
    let button_row = title_row.translate(Vec2::new(0.0, controls_h));
    let mut controls = ui.new_child(egui::UiBuilder::new().max_rect(button_row));
    let controls = {
        let ui = &mut controls;
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            match model.status.as_str() {
                "installed" => {
                    if !model.in_use
                        && TextButton::new(ButtonKind::Secondary, "Delete")
                            .show(ui, p)
                            .clicked()
                    {
                        *deleting_model = Some(model.id.clone());
                    }
                    let label = if model.in_use { "In use" } else { "Downloaded" };
                    badge(ui, p, Tone::Success, label);
                }
                "downloading" => {
                    let text = match (model.received_bytes, model.total_bytes) {
                        (Some(rx), Some(total)) if total > 0 => {
                            let pct = ((rx.saturating_mul(100)) / total).min(100);
                            format!("Downloading {pct}%")
                        }
                        _ => "Downloading".to_owned(),
                    };
                    badge(ui, p, Tone::Info, &text);
                }
                "extracting" => {
                    badge(ui, p, Tone::Info, "Extracting");
                }
                "failed" => {
                    if TextButton::new(ButtonKind::Secondary, "Retry")
                        .show(ui, p)
                        .clicked()
                    {
                        out.action = Some(VoiceAction::DownloadModel(model.id.clone()));
                    }
                }
                _ => {
                    if TextButton::new(ButtonKind::Secondary, "Download")
                        .show(ui, p)
                        .clicked()
                    {
                        out.action = Some(VoiceAction::DownloadModel(model.id.clone()));
                    }
                }
            }
            if model.is_default && width >= ui_row(330.0) {
                badge(ui, p, Tone::Neutral, "Default");
            }
            if let Some(runtime) = model.runtime.as_deref() && width >= ui_row(420.0) {
                let tone = if runtime == "transcribe-cpp" {
                    Tone::Info
                } else {
                    Tone::Neutral
                };
                badge(ui, p, tone, runtime);
            }
        })
        .response
        .rect
    };

    let cy = title_row.center().y;
    paint_radio(ui, p, Pos2::new(rect.left() + 7.0, cy), selected);
    let left = rect.left() + INDENT;
    let right = if stacked { rect.right() } else { controls.left() - 12.0 };
    let name_room = (right - left).max(0.0);
    let weight = if selected { Weight::SemiBold } else { Weight::Medium };
    let name_font = ui_font(weight, 13.0);
    let name_w = paint_truncated_text(
        ui.painter(),
        left,
        cy,
        name_room,
        &model.label,
        name_font.clone(),
        p.foreground,
    );
    let meta_left = left + name_w + 10.0;
    if right - meta_left > 12.0 {
        let meta = format!(
            "{} · {}",
            format_model_size(model.download_size_bytes),
            format_languages_short(&model.languages)
        );
        paint_truncated_text(ui.painter(), meta_left, cy, right - meta_left, &meta, small.clone(), p.foreground_muted);
    }
    let body_painter = if virtualized.is_some() {
        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()))
    } else {
        ui.painter().clone()
    };
    let failed_error = (model.status == "failed")
        .then(|| model.error.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .flatten();
    if virtualized.is_some() && let Some(err) = failed_error {
        let body_w = (width - INDENT).max(0.0);
        paint_truncated_text(
            &body_painter,
            left,
            button_row.bottom() + ui_row(9.0),
            body_w,
            &model.description,
            small.clone(),
            p.foreground_muted,
        );
        let color = p.status_text(Tone::Danger.color(p), p.surface1);
        let err_y = button_row.bottom() + ui_row(26.0);
        paint_truncated_text(&body_painter, left, err_y, body_w, err, small.clone(), color);
        let err_rect = Rect::from_min_size(
            Pos2::new(left, button_row.bottom() + ui_row(18.0)),
            Vec2::new(body_w, ui_row(16.0)),
        );
        if pointer_in(ui, err_rect) {
            let full_w = cached_no_wrap_galley(ui.painter(), err, small, color).size().x;
            if full_w > body_w + 1.0 {
                let err_resp = ui.interact(
                    err_rect,
                    ui.make_persistent_id(("voice_model_err_tip", &model.id)),
                    Sense::hover(),
                );
                tooltip(err_resp, p, err, None);
            }
        }
    } else {
        body_painter.galley(Pos2::new(left, button_row.bottom()), about, p.foreground_muted);
        if let Some(err) = failed_error {
            let color = p.status_text(Tone::Danger.color(p), p.surface1);
            let galley = wrapped_galley(ui, err, small, color, (width - INDENT).max(40.0));
            let (_, rect) = ui.allocate_space(Vec2::new(width, galley.size().y + 2.0));
            ui.painter().galley(rect.min + Vec2::new(INDENT, 2.0), galley, color);
        }
    }
    let name_rect = Rect::from_min_size(Pos2::new(left, title_row.top()), Vec2::new(name_room, title_h));
    if name_room > 0.0 && pointer_in(ui, name_rect) {
        let full_w = cached_no_wrap_galley(ui.painter(), &model.label, name_font, p.foreground).size().x;
        if full_w > name_room + 1.0 {
            tooltip(resp, p, &model.label, None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn show_local_model_select_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    title: &str,
    env_key: &str,
    kind: &str,
    model_field: &mut Option<String>,
    env_overrides: &BTreeMap<String, String>,
    models: &[LocalSpeechModel],
    out: &mut VoiceOutcome,
    build_patch: impl FnOnce(&str) -> Value,
) {
    let model_env = env_overrides.get(env_key);
    let kind_models: Vec<&LocalSpeechModel> = models.iter().filter(|m| m.kind == kind).collect();
    let current_id = model_field
        .as_deref()
        .filter(|id| !id.is_empty())
        .or_else(|| kind_models.iter().find(|m| m.is_default).map(|m| m.id.as_str()));
    let current_label = current_id
        .and_then(|id| kind_models.iter().find(|m| m.id == id).map(|m| m.label.as_str()))
        .or(current_id)
        .unwrap_or("Default");
    let hint = model_env
        .map(|v| format!("Set by {v}"))
        .unwrap_or_else(|| {
            if kind == "stt" {
                "Local model used during voice mode.".to_owned()
            } else {
                "Local ONNX voice used for spoken replies.".to_owned()
            }
        });
    let mut chosen: Option<String> = None;
    setting_row(ui, p, title, &hint, |ui| {
        ui.add_enabled_ui(model_env.is_none() && !kind_models.is_empty(), |ui| {
            select(
                ui,
                p,
                id_salt,
                current_label,
                SelectStyle {
                    width: Some(ui.available_width().min(ui_row(210.0))),
                    ..Default::default()
                },
                |ui| {
                    for entry in &kind_models {
                        let suffix = format_model_size(entry.download_size_bytes);
                        let row = MenuRow {
                            label: entry.label.as_str(),
                            detail: suffix.as_str(),
                            selected: current_id == Some(entry.id.as_str()),
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() && current_id != Some(entry.id.as_str()) {
                            chosen = Some(entry.id.clone());
                        }
                    }
                },
            );
        });
    });
    if let Some(id) = chosen {
        *model_field = Some(id.clone());
        out.daemon_patch = Some(build_patch(&id));
    }
}

#[allow(clippy::too_many_arguments)]
fn show_openai_stt_fields(
    ui: &mut Ui,
    p: &Palette,
    id_prefix: &str,
    site_path: &str,
    stt: &mut SpeechSttSettings,
    env_overrides: &BTreeMap<String, String>,
    draft: &mut SiteDraft,
    out: &mut VoiceOutcome,
    build_patch: impl FnOnce(Value) -> Value,
) {
    let saved_custom = is_custom_openai_base_url(
        stt.base_url.as_deref(),
        stt.has_custom_base_url,
        env_overrides.contains_key(&format!("{site_path}.baseUrl")),
    );
    draft.sync_stt(stt, saved_custom);

    let draft_custom = is_custom_openai_base_url(
        Some(&draft.base_url),
        stt.has_custom_base_url,
        env_overrides.contains_key(&format!("{site_path}.baseUrl")),
    );
    let model_env = env_overrides.get(&format!("{site_path}.model"));
    let base_url_env = env_overrides.get(&format!("{site_path}.baseUrl"));
    let api_key_env = env_overrides.get(&format!("{site_path}.apiKey"));
    let lang_env = env_overrides.get(&format!("{site_path}.language"));
    let width = ui.available_width();
    let base_url_error = {
        let trimmed = draft.base_url.trim();
        (!trimmed.is_empty() && !is_valid_http_url(trimmed))
            .then_some("Base URL must start with http:// or https://.")
    };
    if let Some(err) = base_url_error {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, err);
        ui.add_space(10.0);
    }

    // Model + presets
    field_label(ui, p, "Model");
    if let Some(env_name) = model_env {
        ui.add(egui::Label::new(muted(p, format!("Set by {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    ui.add_enabled_ui(model_env.is_none(), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let preset_w = ui_row(112.0).min((width * 0.4).max(ui_row(72.0)));
            let field_w = (width - preset_w - 8.0).max(80.0);
            let placeholder = if draft_custom {
                DEFAULT_OPENAI_CUSTOM_STT_MODEL
            } else {
                DEFAULT_OPENAI_OFFICIAL_STT_MODEL
            };
            text_field(
                ui,
                p,
                format!("{id_prefix}_model"),
                &mut draft.model,
                placeholder,
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
            select(
                ui,
                p,
                format!("{id_prefix}_model_preset"),
                "Presets",
                SelectStyle {
                    width: Some(preset_w),
                    ..Default::default()
                },
                |ui| {
                    let presets: &[&str] = if draft_custom {
                        &[DEFAULT_OPENAI_CUSTOM_STT_MODEL, DEFAULT_OPENAI_OFFICIAL_STT_MODEL]
                    } else {
                        &[DEFAULT_OPENAI_OFFICIAL_STT_MODEL]
                    };
                    for &preset in presets {
                        let row = MenuRow {
                            label: preset,
                            selected: draft.model.trim() == preset,
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            draft.model = preset.to_owned();
                        }
                    }
                },
            );
        });
    });

    ui.add_space(12.0);
    field_label(ui, p, "Base URL");
    if let Some(env_name) = base_url_env {
        ui.add(egui::Label::new(muted(p, format!("Fallback from {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    text_field(
        ui,
        p,
        format!("{id_prefix}_base_url"),
        &mut draft.base_url,
        "https://api.openai.com/v1",
        width,
        FieldStyle { mono: true, ..Default::default() },
    );

    ui.add_space(12.0);
    field_label(ui, p, "API key");
    let key_placeholder = if stt.has_api_key && !draft.clear_api_key {
        "Enter a new key to replace the saved one."
    } else if draft_custom {
        "Optional for custom servers"
    } else {
        "sk-..."
    };
    if let Some(env_name) = api_key_env
        && !stt.has_api_key
    {
        ui.add(egui::Label::new(muted(p, format!("Fallback from {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    if text_field(
        ui,
        p,
        format!("{id_prefix}_api_key"),
        &mut draft.api_key,
        key_placeholder,
        width,
        FieldStyle { password: true, ..Default::default() },
    )
    .changed()
        && !draft.api_key.trim().is_empty()
    {
        draft.clear_api_key = false;
    }
    if stt.has_api_key && draft.api_key.trim().is_empty() {
        ui.add_space(6.0);
        let label = if draft.clear_api_key {
            "Keep saved key"
        } else {
            "Clear saved key"
        };
        ui.with_layout(
            egui::Layout::left_to_right(Align::Center).with_main_wrap(true),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                if TextButton::new(ButtonKind::Secondary, label)
                    .show(ui, p)
                    .clicked()
                {
                    draft.clear_api_key = !draft.clear_api_key;
                }
                if draft.clear_api_key {
                    let warn = p.status_text(Tone::Warning.color(p), p.surface1);
                    ui.label(muted(p, "Saved key will be removed on save.").color(warn));
                }
            },
        );
    }

    ui.add_space(12.0);
    field_label(ui, p, "Language");
    if let Some(env_name) = lang_env {
        ui.add(egui::Label::new(muted(p, format!("Set by {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    ui.add_enabled_ui(lang_env.is_none(), |ui| {
        text_field(
            ui,
            p,
            format!("{id_prefix}_lang"),
            &mut draft.language,
            "Auto-detect",
            width,
            FieldStyle::default(),
        );
    });

    let saved_model = resolve_openai_stt_model(stt.model.as_deref(), saved_custom);
    let saved_base_url = stt.base_url.clone().unwrap_or_default();
    let saved_lang = stt.language.clone().unwrap_or_default();
    let dirty = draft.model.trim() != saved_model
        || draft.base_url.trim() != saved_base_url
        || draft.language.trim() != saved_lang
        || !draft.api_key.trim().is_empty()
        || draft.clear_api_key;

    if dirty {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let save_clicked = ui
                .add_enabled_ui(base_url_error.is_none(), |ui| {
                    TextButton::new(ButtonKind::Primary, "Save")
                        .show(ui, p)
                        .clicked()
                })
                .inner;
            if save_clicked {
                let mut map = Map::new();
                map.insert("provider".into(), Value::String("openai".into()));
                if model_env.is_none() && draft.model.trim() != saved_model {
                    let val = draft.model.trim();
                    map.insert(
                        "model".into(),
                        if val.is_empty() {
                            Value::Null
                        } else {
                            Value::String(val.to_owned())
                        },
                    );
                    stt.model = (!val.is_empty()).then(|| val.to_owned());
                }
                if draft.base_url.trim() != saved_base_url {
                    let val = draft.base_url.trim();
                    map.insert(
                        "baseUrl".into(),
                        if val.is_empty() {
                            Value::Null
                        } else {
                            Value::String(val.to_owned())
                        },
                    );
                    stt.base_url = (!val.is_empty()).then(|| val.to_owned());
                }
                if !draft.api_key.trim().is_empty() {
                    map.insert("apiKey".into(), Value::String(draft.api_key.trim().to_owned()));
                    stt.has_api_key = true;
                    draft.api_key.clear();
                } else if draft.clear_api_key {
                    map.insert("apiKey".into(), Value::Null);
                    stt.has_api_key = false;
                    draft.clear_api_key = false;
                }
                if lang_env.is_none() && draft.language.trim() != saved_lang {
                    let val = draft.language.trim();
                    map.insert(
                        "language".into(),
                        if val.is_empty() {
                            Value::Null
                        } else {
                            Value::String(val.to_owned())
                        },
                    );
                    stt.language = (!val.is_empty()).then(|| val.to_owned());
                }
                out.daemon_patch = Some(build_patch(Value::Object(map)));
            }
            if TextButton::new(ButtonKind::Secondary, "Discard")
                .show(ui, p)
                .clicked()
            {
                draft.synced_key.clear();
                draft.sync_stt(stt, saved_custom);
            }
        });
    }
}

fn show_openai_tts_fields(
    ui: &mut Ui,
    p: &Palette,
    tts: &mut SpeechTtsSettings,
    env_overrides: &BTreeMap<String, String>,
    draft: &mut SiteDraft,
    out: &mut VoiceOutcome,
) {
    draft.sync_tts(tts);

    let has_custom_env_base = env_overrides.contains_key("features.voiceMode.tts.baseUrl")
        && tts.has_custom_base_url.unwrap_or(true);
    let base_url_error = validate_openai_tts_base_url(&draft.base_url, has_custom_env_base);
    if let Some(err) = base_url_error {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, err);
        ui.add_space(10.0);
    }

    let width = ui.available_width();
    let base_url_env = env_overrides.get("features.voiceMode.tts.baseUrl");
    let api_key_env = env_overrides.get("features.voiceMode.tts.apiKey");
    let model_env = env_overrides.get("features.voiceMode.tts.model");
    let voice_env = env_overrides.get("features.voiceMode.tts.voice");

    field_label(ui, p, "Base URL");
    if let Some(env_name) = base_url_env {
        ui.add(egui::Label::new(muted(p, format!("Fallback from {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    text_field(
        ui,
        p,
        "voice_mode_tts_base_url",
        &mut draft.base_url,
        "https://your-server/v1",
        width,
        FieldStyle { mono: true, ..Default::default() },
    );

    ui.add_space(12.0);
    field_label(ui, p, "API key");
    let key_placeholder = if tts.has_api_key && !draft.clear_api_key {
        "Enter a new key to replace the saved one."
    } else {
        "Optional"
    };
    if let Some(env_name) = api_key_env
        && !tts.has_api_key
    {
        ui.add(egui::Label::new(muted(p, format!("Fallback from {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    if text_field(
        ui,
        p,
        "voice_mode_tts_api_key",
        &mut draft.api_key,
        key_placeholder,
        width,
        FieldStyle { password: true, ..Default::default() },
    )
    .changed()
        && !draft.api_key.trim().is_empty()
    {
        draft.clear_api_key = false;
    }
    if tts.has_api_key && draft.api_key.trim().is_empty() {
        ui.add_space(6.0);
        let label = if draft.clear_api_key {
            "Keep saved key"
        } else {
            "Clear saved key"
        };
        ui.with_layout(
            egui::Layout::left_to_right(Align::Center).with_main_wrap(true),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                if TextButton::new(ButtonKind::Secondary, label)
                    .show(ui, p)
                    .clicked()
                {
                    draft.clear_api_key = !draft.clear_api_key;
                }
                if draft.clear_api_key {
                    let warn = p.status_text(Tone::Warning.color(p), p.surface1);
                    ui.label(muted(p, "Saved key will be removed on save.").color(warn));
                }
            },
        );
    }

    ui.add_space(12.0);
    field_label(ui, p, "Model");
    if let Some(env_name) = model_env {
        ui.add(egui::Label::new(muted(p, format!("Set by {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    ui.add_enabled_ui(model_env.is_none(), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let preset_w = ui_row(112.0).min((width * 0.4).max(ui_row(72.0)));
            let field_w = (width - preset_w - 8.0).max(80.0);
            text_field(
                ui,
                p,
                "voice_mode_tts_model_input",
                &mut draft.model,
                DEFAULT_OPENAI_TTS_MODEL,
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
            select(
                ui,
                p,
                "voice_mode_tts_model_presets",
                "Presets",
                SelectStyle {
                    width: Some(preset_w),
                    ..Default::default()
                },
                |ui| {
                    for &preset in OPENAI_TTS_MODELS {
                        let row = MenuRow {
                            label: preset,
                            selected: draft.model.trim() == preset,
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            draft.model = preset.to_owned();
                        }
                    }
                },
            );
        });
    });

    ui.add_space(12.0);
    field_label(ui, p, "Voice");
    if let Some(env_name) = voice_env {
        ui.add(egui::Label::new(muted(p, format!("Set by {env_name}"))).wrap());
        ui.add_space(4.0);
    }
    ui.add_enabled_ui(voice_env.is_none(), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let preset_w = ui_row(112.0).min((width * 0.4).max(ui_row(72.0)));
            let field_w = (width - preset_w - 8.0).max(80.0);
            text_field(
                ui,
                p,
                "voice_mode_tts_voice_input",
                &mut draft.voice,
                DEFAULT_OPENAI_VOICE,
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
            select(
                ui,
                p,
                "voice_mode_tts_voice_presets",
                "Presets",
                SelectStyle {
                    width: Some(preset_w),
                    ..Default::default()
                },
                |ui| {
                    for &voice in OPENAI_VOICES {
                        let row = MenuRow {
                            label: voice,
                            selected: draft.voice.trim() == voice,
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            draft.voice = voice.to_owned();
                        }
                    }
                },
            );
        });
    });

    let saved_base = tts.base_url.clone().unwrap_or_default();
    let saved_model = tts
        .model
        .clone()
        .unwrap_or_else(|| DEFAULT_OPENAI_TTS_MODEL.to_owned());
    let saved_voice = tts
        .voice
        .clone()
        .unwrap_or_else(|| DEFAULT_OPENAI_VOICE.to_owned());
    let dirty = draft.base_url.trim() != saved_base
        || draft.model.trim() != saved_model
        || draft.voice.trim() != saved_voice
        || !draft.api_key.trim().is_empty()
        || draft.clear_api_key;

    if dirty {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_enabled_ui(base_url_error.is_none(), |ui| {
                if TextButton::new(ButtonKind::Primary, "Save")
                    .show(ui, p)
                    .clicked()
                {
                    let mut map = Map::new();
                    map.insert("provider".into(), Value::String("openai".into()));
                    if draft.base_url.trim() != saved_base {
                        let val = draft.base_url.trim();
                        map.insert(
                            "baseUrl".into(),
                            if val.is_empty() {
                                Value::Null
                            } else {
                                Value::String(val.to_owned())
                            },
                        );
                        tts.base_url = (!val.is_empty()).then(|| val.to_owned());
                    }
                    if !draft.api_key.trim().is_empty() {
                        map.insert("apiKey".into(), Value::String(draft.api_key.trim().to_owned()));
                        tts.has_api_key = true;
                        draft.api_key.clear();
                    } else if draft.clear_api_key {
                        map.insert("apiKey".into(), Value::Null);
                        tts.has_api_key = false;
                        draft.clear_api_key = false;
                    }
                    if model_env.is_none() && draft.model.trim() != saved_model {
                        let val = draft.model.trim();
                        map.insert(
                            "model".into(),
                            if val.is_empty() {
                                Value::Null
                            } else {
                                Value::String(val.to_owned())
                            },
                        );
                        tts.model = (!val.is_empty()).then(|| val.to_owned());
                    }
                    if voice_env.is_none() && draft.voice.trim() != saved_voice {
                        let val = draft.voice.trim();
                        map.insert(
                            "voice".into(),
                            if val.is_empty() {
                                Value::Null
                            } else {
                                Value::String(val.to_owned())
                            },
                        );
                        tts.voice = (!val.is_empty()).then(|| val.to_owned());
                    }
                    out.daemon_patch = Some(json!({
                        "features": { "voiceMode": { "tts": Value::Object(map) } }
                    }));
                }
            });
            if TextButton::new(ButtonKind::Secondary, "Discard")
                .show(ui, p)
                .clicked()
            {
                draft.synced_key.clear();
                draft.sync_tts(tts);
            }
        });
    }
}

fn is_official_openai_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(after_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    else {
        return false;
    };
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    host.eq_ignore_ascii_case("api.openai.com")
}

fn is_valid_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some(after_scheme) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    else {
        return false;
    };
    let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

fn is_custom_openai_base_url(
    base_url: Option<&str>,
    has_custom_base_url: Option<bool>,
    has_env_base_url: bool,
) -> bool {
    if let Some(url) = base_url.map(str::trim).filter(|s| !s.is_empty()) {
        return is_valid_http_url(url) && !is_official_openai_url(url);
    }
    has_custom_base_url.unwrap_or(has_env_base_url)
}

fn resolve_openai_stt_model(model: Option<&str>, is_custom_base_url: bool) -> String {
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_owned();
    }
    if is_custom_base_url {
        DEFAULT_OPENAI_CUSTOM_STT_MODEL.to_owned()
    } else {
        DEFAULT_OPENAI_OFFICIAL_STT_MODEL.to_owned()
    }
}

fn validate_openai_tts_base_url(base_url: &str, has_custom_env_base: bool) -> Option<&'static str> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return (!has_custom_env_base).then_some(
            "Enter an OpenAI-compatible server URL. OpenAI discontinued hosted /v1/audio/speech.",
        );
    }
    if !is_valid_http_url(trimmed) {
        return Some("Base URL must start with http:// or https://.");
    }
    if is_official_openai_url(trimmed) {
        return Some("OpenAI discontinued hosted /v1/audio/speech. Use a custom server URL or Local.");
    }
    None
}

pub(super) fn format_model_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else {
        format!("{} MB", mb.round() as u64)
    }
}

pub(super) fn format_languages_short(languages: &[String]) -> String {
    match languages {
        [] => "Unknown language".to_owned(),
        [only] => match only.as_str() {
            "en" | "en-US" | "en-GB" => "English".to_owned(),
            "ja" => "Japanese".to_owned(),
            "ru" => "Russian".to_owned(),
            "de" => "German".to_owned(),
            "fr" => "French".to_owned(),
            "es" => "Spanish".to_owned(),
            other => other.to_uppercase(),
        },
        many if many.len() <= 5 => many
            .iter()
            .map(|code| code.to_uppercase())
            .collect::<Vec<_>>()
            .join(", "),
        many => format!("{} languages", many.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        DictationFeatureSettings, SpeechFeatures, VoiceModeFeatureSettings,
    };
    use crate::theme::ThemeKind;
    use egui::{Pos2, Rect, Vec2};

    fn sample_config() -> DaemonConfig {
        DaemonConfig {
            features: Some(SpeechFeatures {
                dictation: DictationFeatureSettings {
                    enabled: true,
                    stt: SpeechSttSettings {
                        provider: "local".into(),
                        model: Some("parakeet-tdt-0.6b-v2-int8".into()),
                        ..Default::default()
                    },
                },
                voice_mode: VoiceModeFeatureSettings {
                    enabled: false,
                    stt: SpeechSttSettings {
                        provider: "local".into(),
                        model: Some("parakeet-tdt-0.6b-v2-int8".into()),
                        ..Default::default()
                    },
                    tts: SpeechTtsSettings {
                        provider: "local".into(),
                        model: Some("kokoro-en-v0_19".into()),
                        ..Default::default()
                    },
                },
            }),
            ..Default::default()
        }
    }

    fn sample_models() -> VoiceModelsState {
        VoiceModelsState {
            loaded: true,
            loading: false,
            error: None,
            last_poll: None,
            models: vec![
                LocalSpeechModel {
                    id: "parakeet-tdt-0.6b-v2-int8".into(),
                    kind: "stt".into(),
                    label: "Parakeet v2".into(),
                    description: "Accurate English transcription.".into(),
                    languages: vec!["en".into()],
                    download_size_bytes: 482_423_982,
                    is_default: true,
                    in_use: true,
                    status: "installed".into(),
                    ..Default::default()
                },
                LocalSpeechModel {
                    id: "whisper-base".into(),
                    kind: "stt".into(),
                    label: "Whisper Base".into(),
                    description: "Compact Whisper model.".into(),
                    languages: (0..99).map(|i| format!("l{i}")).collect(),
                    download_size_bytes: 207_557_382,
                    is_default: false,
                    in_use: false,
                    status: "not_installed".into(),
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn only_a_model_on_sherpa_onnx_fixes_the_device_to_the_cpu() {
        let mut models = sample_models().models;
        assert_eq!(cpu_only_model(&models, Some("parakeet-tdt-0.6b-v2-int8")), Some("Parakeet v2"));
        assert_eq!(cpu_only_model(&models, None), Some("Parakeet v2"), "the default model");
        assert_eq!(cpu_only_model(&models, Some("unknown")), None);
        models[0].runtime = Some("transcribe-cpp".into());
        assert_eq!(cpu_only_model(&models, None), None);
    }

    #[test]
    fn setup_has_the_dictation_settings_without_deletion_and_voice_mode() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        config.features.as_mut().unwrap().dictation.stt.model = Some("whisper-base".into());
        let mut models = sample_models();
        let mut drafts = VoiceDrafts::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(680.0);
            let outcome = show_controls(ui, &Palette::for_theme(ThemeKind::Light), VoiceView {
                connected: true,
                supported: true,
                config: Some(&mut config),
                models: &mut models,
                drafts: &mut drafts,
            }, true);
            assert!(outcome.daemon_patch.is_none() && outcome.action.is_none());
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        let labels: Vec<_> = update.nodes.iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value())).collect();
        assert!(labels.contains(&"OpenAI") && !labels.contains(&"Delete") && !labels.contains(&"Voice mode"), "{labels:?}");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn selecting_local_stt_model_emits_daemon_patch() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        let mut models = sample_models();
        let mut drafts = VoiceDrafts::default();
        let mut controls = Vec::new();
        let mut time = 0.0;

        let mut pass = |events: Vec<egui::Event>,
                        config: &mut DaemonConfig,
                        models: &mut VoiceModelsState,
                        drafts: &mut VoiceDrafts,
                        controls: &mut Vec<(String, Pos2)>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 1600.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut outcome = VoiceOutcome::default();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                outcome = show(
                    ui,
                    &Palette::for_theme(ThemeKind::Light),
                    &mut AppConfig::default(),
                    VoiceView {
                        connected: true,
                        supported: true,
                        config: Some(config),
                        models,
                        drafts,
                    },
                );
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            outcome
        };

        pass(Vec::new(), &mut config, &mut models, &mut drafts, &mut controls);
        let pos = controls
            .iter()
            .find(|(label, _)| label == "Whisper Base")
            .unwrap_or_else(|| panic!("no Whisper Base in {controls:?}"))
            .1;
        pass(
            vec![egui::Event::PointerMoved(pos)],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        pass(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        let outcome = pass(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        assert_eq!(
            outcome.daemon_patch,
            Some(json!({
                "features": {
                    "dictation": {
                        "stt": {
                            "provider": "local",
                            "model": "whisper-base"
                        }
                    }
                }
            }))
        );
    }

    #[test]
    fn recommended_setup_applies_model_and_device() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        let mut models = sample_models();
        models.models.push(LocalSpeechModel {
            id: "gguf-cohere-transcribe-2.0-nano-q8".into(),
            kind: "stt".into(),
            runtime: Some("transcribe-cpp".into()),
            label: "Cohere Transcribe 2.0 Nano (GGUF)".into(),
            description: "450M multilingual model.".into(),
            languages: vec!["en".into(), "ja".into()],
            download_size_bytes: 527_797_280,
            is_default: false,
            in_use: false,
            status: "installed".into(),
            ..Default::default()
        });
        let mut drafts = VoiceDrafts::default();
        let mut controls = Vec::new();
        let mut time = 0.0;

        let mut pass = |events: Vec<egui::Event>,
                        config: &mut DaemonConfig,
                        models: &mut VoiceModelsState,
                        drafts: &mut VoiceDrafts,
                        controls: &mut Vec<(String, Pos2)>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 2000.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut outcome = VoiceOutcome::default();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                outcome = show(
                    ui,
                    &Palette::for_theme(ThemeKind::Light),
                    &mut AppConfig::default(),
                    VoiceView {
                        connected: true,
                        supported: true,
                        config: Some(config),
                        models,
                        drafts,
                    },
                );
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            outcome
        };

        pass(Vec::new(), &mut config, &mut models, &mut drafts, &mut controls);
        let pos = controls
            .iter()
            .find(|(label, _)| label == "Apply Best overall (GPU)")
            .unwrap_or_else(|| panic!("no Apply Best overall (GPU) in {controls:?}"))
            .1;
        pass(
            vec![egui::Event::PointerMoved(pos)],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        pass(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        let outcome = pass(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut models,
            &mut drafts,
            &mut controls,
        );
        assert_eq!(
            outcome.daemon_patch,
            Some(json!({
                "features": {
                    "dictation": {
                        "stt": {
                            "provider": "local",
                            "model": "gguf-cohere-transcribe-2.0-nano-q8",
                            "device": "gpu"
                        }
                    }
                }
            }))
        );
    }

    #[test]
    fn openai_tts_base_url_validation_rejects_official_openai() {
        assert!(validate_openai_tts_base_url("", false).is_some());
        assert!(validate_openai_tts_base_url("", true).is_none());
        assert!(validate_openai_tts_base_url("https://api.openai.com/v1", false).is_some());
        assert!(validate_openai_tts_base_url("https://localhost:8000/v1", false).is_none());
        assert!(validate_openai_tts_base_url("not-a-url", false).is_some());
    }

    #[test]
    fn formats_model_sizes_and_languages() {
        assert_eq!(format_model_size(482_423_982), "482 MB");
        assert_eq!(format_model_size(1_250_000_000), "1.2 GB");
        assert_eq!(format_languages_short(&["en".into()]), "English");
        assert_eq!(
            format_languages_short(&["zh".into(), "en".into(), "ja".into()]),
            "ZH, EN, JA"
        );
        let many: Vec<String> = (0..25).map(|i| format!("l{i}")).collect();
        assert_eq!(format_languages_short(&many), "25 languages");
    }

    #[test]
    fn audio_settings_toggle_flips_mute_output_while_dictating() {
        use crate::theme::ThemeKind;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = AppConfig::default();
        assert!(config.mute_output_while_dictating);
        let mut time = 0.0;
        let mut controls: Vec<(String, Pos2)> = Vec::new();
        let mut run = |events: Vec<egui::Event>, config: &mut AppConfig, controls: &mut Vec<(String, Pos2)>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 400.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                changed = show_audio_settings(ui, config, &Palette::for_theme(ThemeKind::Light));
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            changed
        };

        assert!(!run(Vec::new(), &mut config, &mut controls));
        let pos = controls
            .iter()
            .find(|(label, _)| label == "Mute system audio while dictating")
            .unwrap_or_else(|| panic!("no mute toggle found in {controls:?}"))
            .1;
        run(vec![egui::Event::PointerMoved(pos)], &mut config, &mut controls);
        run(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut controls,
        );
        let changed = run(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut controls,
        );
        assert!(changed);
        assert!(!config.mute_output_while_dictating);
    }

    #[test]
    fn context_biasing_settings_toggles_and_adds_custom_terms() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = AppConfig::default();
        let mut drafts = VoiceDrafts::default();
        assert!(config.dictation_context_biasing);
        assert!(config.dictation_custom_terms.is_empty());

        drafts.custom_term_input = "Kestrel, SpacetimeDB".to_owned();
        let mut time = 0.0;
        let mut controls: Vec<(String, Pos2)> = Vec::new();
        let mut run = |events: Vec<egui::Event>,
                       config: &mut AppConfig,
                       drafts: &mut VoiceDrafts,
                       controls: &mut Vec<(String, Pos2)>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 500.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                changed = show_context_biasing_settings(
                    ui,
                    config,
                    drafts,
                    &Palette::for_theme(ThemeKind::Light),
                );
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            changed
        };

        assert!(!run(Vec::new(), &mut config, &mut drafts, &mut controls));
        let add_pos = controls
            .iter()
            .find(|(label, _)| label == "Add")
            .unwrap_or_else(|| panic!("no Add button found in {controls:?}"))
            .1;
        run(vec![egui::Event::PointerMoved(add_pos)], &mut config, &mut drafts, &mut controls);
        run(
            vec![egui::Event::PointerButton {
                pos: add_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut drafts,
            &mut controls,
        );
        let added = run(
            vec![egui::Event::PointerButton {
                pos: add_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut drafts,
            &mut controls,
        );
        assert!(added);
        assert_eq!(config.dictation_custom_terms, vec!["Kestrel", "SpacetimeDB"]);
        assert!(drafts.custom_term_input.is_empty());

        // Toggle context biasing off via its accessible switch label.
        run(Vec::new(), &mut config, &mut drafts, &mut controls);
        let toggle_pos = controls
            .iter()
            .find(|(label, _)| label == "Bias dictation with workspace context")
            .unwrap_or_else(|| panic!("no context biasing toggle found in {controls:?}"))
            .1;
        run(vec![egui::Event::PointerMoved(toggle_pos)], &mut config, &mut drafts, &mut controls);
        run(
            vec![egui::Event::PointerButton {
                pos: toggle_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut drafts,
            &mut controls,
        );
        let toggled = run(
            vec![egui::Event::PointerButton {
                pos: toggle_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut config,
            &mut drafts,
            &mut controls,
        );
        assert!(toggled);
        assert!(!config.dictation_context_biasing);

        // Clearing every term asks first, and "Keep" leaves them alone.
        let mut click = |label: &str, config: &mut AppConfig, drafts: &mut VoiceDrafts| {
            run(Vec::new(), config, drafts, &mut controls);
            run(Vec::new(), config, drafts, &mut controls);
            let pos = controls
                .iter()
                .find(|(shown, _)| shown == label)
                .unwrap_or_else(|| panic!("no {label:?} in {controls:?}"))
                .1;
            run(vec![egui::Event::PointerMoved(pos)], config, drafts, &mut controls);
            for pressed in [true, false] {
                let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
                run(vec![egui::Event::PointerButton { pos, button, pressed, modifiers }], config, drafts, &mut controls);
            }
        };
        click("Clear all", &mut config, &mut drafts);
        assert_eq!(config.dictation_custom_terms.len(), 2);
        click("Keep", &mut config, &mut drafts);
        assert_eq!(config.dictation_custom_terms.len(), 2);
        click("Clear all", &mut config, &mut drafts);
        click("Clear terms", &mut config, &mut drafts);
        assert!(config.dictation_custom_terms.is_empty());
    }

    #[test]
    fn openai_tts_can_clear_saved_api_key() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        let tts = &mut config.features.as_mut().unwrap().voice_mode.tts;
        tts.provider = "openai".into();
        tts.base_url = Some("https://speech.example/v1".into());
        tts.has_api_key = true;
        let mut models = sample_models();
        let mut drafts = VoiceDrafts::default();
        let mut controls = Vec::new();
        let mut time = 0.0;

        let mut pass = |events: Vec<egui::Event>,
                        config: &mut DaemonConfig,
                        models: &mut VoiceModelsState,
                        drafts: &mut VoiceDrafts,
                        controls: &mut Vec<(String, Pos2)>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 2400.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut outcome = VoiceOutcome::default();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                outcome = show(
                    ui,
                    &Palette::for_theme(ThemeKind::Light),
                    &mut AppConfig::default(),
                    VoiceView {
                        connected: true,
                        supported: true,
                        config: Some(config),
                        models,
                        drafts,
                    },
                );
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            outcome
        };

        let mut click = |label: &str| {
            pass(Vec::new(), &mut config, &mut models, &mut drafts, &mut controls);
            let pos = controls
                .iter()
                .rev()
                .find(|(shown, _)| shown == label)
                .unwrap_or_else(|| panic!("no {label:?} in {controls:?}"))
                .1;
            pass(vec![egui::Event::PointerMoved(pos)], &mut config, &mut models, &mut drafts, &mut controls);
            pass(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut config,
                &mut models,
                &mut drafts,
                &mut controls,
            );
            pass(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut config,
                &mut models,
                &mut drafts,
                &mut controls,
            )
        };

        click("Clear saved key");
        let outcome = click("Save");
        assert_eq!(
            outcome.daemon_patch,
            Some(json!({
                "features": {
                    "voiceMode": {
                        "tts": {
                            "provider": "openai",
                            "apiKey": null
                        }
                    }
                }
            }))
        );
    }

    #[test]
    fn deleting_installed_local_model_requires_confirmation_even_in_virtualized_catalog() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        let mut models = sample_models();
        for i in 0..20 {
            models.models.push(LocalSpeechModel {
                id: format!("extra-model-{i}"),
                kind: "stt".into(),
                label: format!("Extra Model {i}"),
                description: "Extra transcription model.".into(),
                languages: vec!["en".into()],
                download_size_bytes: 120_000_000,
                is_default: false,
                in_use: false,
                status: if i == 0 { "installed".into() } else { "not_installed".into() },
                ..Default::default()
            });
        }
        let mut drafts = VoiceDrafts::default();
        let mut controls = Vec::new();
        let mut time = 0.0;

        let mut pass = |events: Vec<egui::Event>,
                        config: &mut DaemonConfig,
                        models: &mut VoiceModelsState,
                        drafts: &mut VoiceDrafts,
                        controls: &mut Vec<(String, Pos2)>| {
            time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 2200.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut outcome = VoiceOutcome::default();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(680.0);
                outcome = show(
                    ui,
                    &Palette::for_theme(ThemeKind::Light),
                    &mut AppConfig::default(),
                    VoiceView {
                        connected: true,
                        supported: true,
                        config: Some(config),
                        models,
                        drafts,
                    },
                );
            });
            let update = output.platform_output.accesskit_update.take().expect("accesskit");
            output.drop_without_applying_deltas();
            controls.clear();
            for (_, node) in &update.nodes {
                if let Some(bounds) = node.bounds()
                    && let Some(label) = node.label().or_else(|| node.value())
                {
                    let center =
                        Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32)
                            * 0.5;
                    controls.push((label.to_owned(), center));
                }
            }
            outcome
        };

        let mut click = |label: &str| {
            pass(Vec::new(), &mut config, &mut models, &mut drafts, &mut controls);
            let pos = controls
                .iter()
                .rev()
                .find(|(shown, _)| shown == label)
                .unwrap_or_else(|| panic!("no {label:?} in {controls:?}"))
                .1;
            pass(vec![egui::Event::PointerMoved(pos)], &mut config, &mut models, &mut drafts, &mut controls);
            pass(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut config,
                &mut models,
                &mut drafts,
                &mut controls,
            );
            pass(
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                &mut config,
                &mut models,
                &mut drafts,
                &mut controls,
            )
        };

        let before = click("Delete");
        assert_eq!(before.action, None, "first click opens confirmation dialog");
        assert_eq!(drafts.deleting_model.as_deref(), Some("extra-model-0"));
        let confirmed = click("Delete");
        assert_eq!(
            confirmed.action,
            Some(VoiceAction::DeleteModel("extra-model-0".into()))
        );
    }

    #[test]
    fn large_local_model_catalog_virtualizes_visible_rows_including_failed_state() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = sample_config();
        let mut models = sample_models();
        for i in 0..40 {
            models.models.push(LocalSpeechModel {
                id: format!("catalog-model-{i}"),
                kind: "stt".into(),
                label: format!("Catalog Model {i}"),
                description: "A long description that wraps across multiple lines in standard rows."
                    .into(),
                languages: vec!["en".into()],
                download_size_bytes: 150_000_000,
                is_default: false,
                in_use: false,
                status: if i == 0 { "failed".into() } else { "not_installed".into() },
                error: (i == 0).then(|| "Checksum mismatch while verifying download".into()),
                ..Default::default()
            });
        }
        let mut drafts = VoiceDrafts::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 2200.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(680.0);
            show(
                ui,
                &Palette::for_theme(ThemeKind::Light),
                &mut AppConfig::default(),
                VoiceView {
                    connected: true,
                    supported: true,
                    config: Some(&mut config),
                    models: &mut models,
                    drafts: &mut drafts,
                },
            );
        });
        let update = output.platform_output.accesskit_update.take().expect("accesskit");
        let model_rows = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value()))
            .filter(|label| label.starts_with("Catalog Model "))
            .count();
        assert!(
            model_rows > 0 && model_rows < 15,
            "expected virtualized local model catalog rows, got {model_rows}"
        );
        output.drop_without_applying_deltas();
    }
}
