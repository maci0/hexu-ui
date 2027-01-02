//! How the daemon runs agents. These settings apply to every window and phone connected to it.

mod profiles;

use crate::display::{plural, provider_entry_name};
use crate::icons::Icon;
use crate::protocol::{
    DaemonConfig, ProviderConfigField, ProviderSnapshotEntry, WorkspaceSandboxSettings, browser_tools_patch,
};
use crate::theme::{Palette, ui_row};
use crate::ui::settings::{field_label, row_rule, section_gap, section_heading, setting_row, setting_row_with};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, MenuRow, SelectStyle, TextButton, Tone, badge, busy_button,
    cached_no_wrap_galley, card, confirm_dialog, growing_field, loading_row, menu_row, muted,
    notice, paint_provider, pointer_in, select, text_field, toggle_switch, tooltip,
};
use egui::Ui;
use serde_json::{Value, json};

/// What the daemon tells an agent that it resumes, unless it is set.
const RESUME_PROMPT: &str = "Resume working.";

/// Width of the provider's mark in front of its name.
const ICON_COLUMN: f32 = 30.0;

/// Prompts and custom fields that are typed and not saved yet.
#[derive(Clone, Debug, Default)]
pub struct Drafts {
    pub(crate) profiles: profiles::Profiles,
    confirm_hooks: Option<bool>,
    metadata: Option<String>,
    git_rate: Option<String>,
    git_concurrency: Option<String>,
    resume_prompt: Option<String>,
    system_prompt: Option<String>,
    agent_shell: Option<String>,
    workspace_sandbox_limits: Option<WorkspaceSandboxLimitsDraft>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WorkspaceSandboxLimitsDraft {
    memory: String,
    cpu: String,
    swap: String,
    tasks: String,
    error: Option<String>,
}

pub struct DaemonView<'a> {
    pub features: crate::protocol::ServerFeatures,
    pub saving: bool,
    pub connected: bool,
    pub supports_profiles: bool,
    pub profile_controls: Option<crate::state::CachedProviderControls>,
    /// `None` without a connection, and until the daemon has sent it.
    pub config: Option<&'a mut DaemonConfig>,
    pub providers: &'a mut [ProviderSnapshotEntry],
    pub drafts: &'a mut Drafts,
}

/// The rows of a card with a rule between them. A setting that the daemon does not have gets none.
struct Rows<'a> {
    ui: &'a mut Ui,
    p: &'a Palette,
    empty: bool,
    patch: Option<Value>,
}

impl Rows<'_> {
    fn separate(&mut self) {
        if !std::mem::take(&mut self.empty) {
            row_rule(self.ui, self.p);
        }
    }

    /// A setting that belongs to the row above it.
    fn below(&mut self, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
        self.ui.add_space(8.0);
        let row = self.ui.available_rect_before_wrap();
        let min_x = (row.left() + ICON_COLUMN).min(row.right());
        let beside_icon = egui::UiBuilder::new().max_rect(row.with_min_x(min_x));
        self.ui.scope_builder(beside_icon, |ui| setting_row(ui, self.p, title, hint, control));
    }

    fn switch(&mut self, on: &mut Option<bool>, title: &str, hint: &str, patch: impl FnOnce(bool) -> Value) {
        let Some(on) = on else {
            return;
        };
        self.separate();
        let changed = &mut self.patch;
        setting_row(self.ui, self.p, title, hint, |ui| {
            if toggle_switch(ui, self.p, on, title) {
                *changed = Some(patch(*on));
            }
        });
    }
}

/// A card of settings. Returns what the user changed in it.
fn rows(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Rows<'_>)) -> Option<Value> {
    card(ui, p, |ui| {
        let mut rows = Rows { ui, p, empty: true, patch: None };
        content(&mut rows);
        rows.patch
    })
}

/// A prompt with buttons that show while it differs from the saved one. An empty one is saved as
/// `default`. Returns the prompt to save.
fn prompt_field(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    saved: &mut String,
    draft: &mut Option<String>,
    (hint, default): (&str, &str),
    saving: bool,
) -> Option<String> {
    let mut text = draft.clone().unwrap_or_else(|| saved.clone());
    let width = ui.available_width();
    if growing_field(ui, p, id, &mut text, hint, width).changed() {
        *draft = Some(text.clone()).filter(|text| text != saved);
    }
    draft.as_ref()?;
    ui.add_space(8.0);
    let (save, discard) = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let save = busy_button(TextButton::new(ButtonKind::Primary, "Save"), saving)
                .enabled(!saving)
                .show(ui, p)
                .clicked();
            let discard = TextButton::new(ButtonKind::Secondary, "Discard").show(ui, p).clicked();
            (save, discard)
        })
        .inner;
    if save || discard {
        *draft = None;
    }
    save.then(|| {
        let text = if text.trim().is_empty() { default.to_owned() } else { text };
        saved.clone_from(&text);
        text
    })
}

fn shell_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path)
}

fn agent_shell_button_label(
    saved: Option<&str>,
    inherited: Option<&str>,
    editing_custom: bool,
) -> String {
    if editing_custom {
        return "Custom path".to_owned();
    }
    match saved {
        Some(path) => shell_basename(path).to_owned(),
        None => match inherited {
            Some(default) => format!("Default ({})", shell_basename(default)),
            None => "Default".to_owned(),
        },
    }
}

fn show_agent_shell_row(
    rows: &mut Rows<'_>,
    saved: &mut Option<String>,
    inherited: Option<&str>,
    available: &[String],
    draft: &mut Option<String>,
    saving: bool,
) {
    rows.separate();
    let is_custom = saved.as_deref().is_some_and(|path| !available.iter().any(|item| item == path));
    let editing_custom = draft.is_some();
    let button_label = agent_shell_button_label(saved.as_deref(), inherited, editing_custom);
    let hint = match saved.as_deref() {
        Some(path) => format!("Agents run commands with {path}. Codex and terminals use your login shell."),
        None => "For agents. Codex and terminals use your login shell.".to_owned(),
    };
    let mut selected_patch: Option<Option<String>> = None;
    let mut open_custom = false;
    setting_row(rows.ui, rows.p, "Shell", &hint, |ui| {
        let style = SelectStyle { width: Some(ui.available_width().min(ui_row(210.0))), ..Default::default() };
        select(ui, rows.p, "agent_shell_select", &button_label, style, |ui| {
            let default_detail = inherited.unwrap_or("");
            if menu_row(
                ui,
                rows.p,
                MenuRow {
                    label: "Default",
                    detail: default_detail,
                    selected: saved.is_none() && !editing_custom,
                    ..Default::default()
                },
            )
            .clicked()
            {
                selected_patch = Some(None);
                ui.close();
            }
            for shell in available {
                let is_selected = !editing_custom && saved.as_deref() == Some(shell.as_str());
                if menu_row(
                    ui,
                    rows.p,
                    MenuRow {
                        label: shell_basename(shell),
                        detail: shell,
                        selected: is_selected,
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    selected_patch = Some(Some(shell.clone()));
                    ui.close();
                }
            }
            let custom_detail = if is_custom { saved.as_deref().unwrap_or("") } else { "" };
            if menu_row(
                ui,
                rows.p,
                MenuRow {
                    label: "Custom path",
                    detail: custom_detail,
                    selected: editing_custom || is_custom,
                    ..Default::default()
                },
            )
            .clicked()
            {
                open_custom = true;
                ui.close();
            }
        });
    });

    if let Some(next_shell) = selected_patch {
        *draft = None;
        if *saved != next_shell {
            *saved = next_shell.clone();
            rows.patch = Some(json!({ "agentShell": next_shell }));
        }
    } else if open_custom {
        *draft = Some(saved.clone().unwrap_or_default());
    }

    if let Some(text) = draft.as_mut() {
        rows.ui.add_space(8.0);
        field_label(rows.ui, rows.p, "Shell executable path");
        let width = rows.ui.available_width();
        let resp = text_field(
            rows.ui,
            rows.p,
            "agent_shell_custom",
            text,
            "/bin/bash",
            width,
            FieldStyle { mono: true, ..Default::default() },
        );
        let enter = !saving && resp.lost_focus() && rows.ui.input(|i| i.key_pressed(egui::Key::Enter));
        rows.ui.add_space(8.0);
        let (save, cancel) = rows
            .ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let save = busy_button(TextButton::new(ButtonKind::Primary, "Save"), saving)
                    .enabled(!saving)
                    .show(ui, rows.p)
                    .clicked();
                let cancel = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, rows.p).clicked();
                (save, cancel)
            })
            .inner;
        if save || enter {
            let trimmed = text.trim();
            let next_shell = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            *draft = None;
            if *saved != next_shell {
                *saved = next_shell.clone();
                rows.patch = Some(json!({ "agentShell": next_shell }));
            }
        } else if cancel {
            *draft = None;
        }
    }
}

/// Tells why the daemon's settings are missing.
pub(super) fn show_missing(ui: &mut Ui, p: &Palette, connected: bool) {
    if connected {
        loading_row(ui, p, "Loading daemon settings");
    } else {
        notice(ui, p, Icon::Info, Tone::Info, "Connect in Settings → Connection to manage daemon settings.");
    }
}


const WORKSPACE_SANDBOX_MODES: [(&str, &str, &str); 6] = [
    ("none", "Off", "Workspaces share the limits of the daemon"),
    ("auto", "Auto", "Choose a backend on the daemon host"),
    ("cgroup", "Control group", "Linux, inside the group of the daemon"),
    ("systemd", "systemd slice", "Linux, a user slice for each workspace"),
    ("job", "Job object", "Windows"),
    ("process-group", "Process group", "Linux or macOS, without resource caps"),
];

fn workspace_sandbox_mode_label(mode: &str) -> &str {
    WORKSPACE_SANDBOX_MODES
        .iter()
        .find_map(|(id, label, _)| (*id == mode).then_some(*label))
        .unwrap_or(mode)
}

fn show_workspace_sandbox_section(
    ui: &mut Ui,
    p: &Palette,
    ws: &WorkspaceSandboxSettings,
    draft: &mut Option<WorkspaceSandboxLimitsDraft>,
    saving: bool,
) -> Option<Value> {
    let about = "Archiving a workspace stops its grouped agents, terminals and scripts.";
    crate::ui::settings::section_heading(ui, p, "Workspace limits", about);
    rows(ui, p, |rows| {
        rows.separate();
        let has_limits = ws.enforces_resource_limits != Some(false);
        let active_hint = match ws.active_backend.as_deref() {
            _ if ws.mode == "none" => "Agents, terminals and scripts of a workspace have no limits of their own.".to_owned(),
            Some(backend) if has_limits => format!("Uses: {}.", workspace_sandbox_mode_label(backend)),
            Some(backend) => format!("{} groups processes but does not enforce resource caps.", workspace_sandbox_mode_label(backend)),
            None => "Applies when the next workspace starts something.".to_owned(),
        };
        let current_label = workspace_sandbox_mode_label(&ws.mode).to_owned();
        let mut selected_mode: Option<String> = None;
        setting_row(rows.ui, rows.p, "Workspace sandbox", &active_hint, |ui| {
            let style = SelectStyle { width: Some(ui.available_width().min(ui_row(210.0))), ..Default::default() };
            select(ui, rows.p, "workspace_sandbox_mode", &current_label, style, |ui| {
                for (id, label, detail) in WORKSPACE_SANDBOX_MODES {
                    if menu_row(
                        ui,
                        rows.p,
                        MenuRow {
                            label,
                            detail,
                            selected: ws.mode == id,
                            ..Default::default()
                        },
                    )
                    .clicked()
                    {
                        selected_mode = Some(id.to_owned());
                        ui.close();
                    }
                }
            });
        });
        if let Some(next_mode) = selected_mode
            && next_mode != ws.mode
        {
            rows.patch = Some(json!({ "workspaceSandbox": { "mode": next_mode } }));
        }

        if ws.mode == "none" {
            return;
        }

        rows.separate();
        let saved = WorkspaceSandboxLimitsDraft {
            memory: ws.memory.clone().unwrap_or_default(),
            cpu: ws.cpu.clone().unwrap_or_default(),
            swap: ws.swap.clone().unwrap_or_default(),
            tasks: ws.tasks.map(|n| n.to_string()).unwrap_or_default(),
            error: None,
        };
        if draft.as_ref() == Some(&saved) {
            *draft = None;
        }
        let mut current = draft.clone().unwrap_or_else(|| saved.clone());
        let mut edited = false;
        let avail = rows.ui.available_width();
        let stacked = avail < ui_row(520.0);
        let col_width = if stacked { avail } else { ((avail - 12.0) / 2.0).max(120.0) };
        let label_font = crate::theme::ui_font(fastframe_fonts::Weight::Medium, 13.0);
        let mut pair = |ui: &mut Ui, fields: [(&str, &str, &str, &mut String); 2]| {
            if stacked {
                for (idx, (id, label, example, value)) in fields.into_iter().enumerate() {
                    if idx > 0 {
                        ui.add_space(12.0);
                    }
                    field_label(ui, rows.p, label);
                    let hint = format!("No limit, or {example}");
                    let style = FieldStyle { mono: true, ..Default::default() };
                    edited |= text_field(ui, rows.p, id, value, &hint, col_width, style).changed();
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for (id, label, example, value) in fields {
                        ui.allocate_ui_with_layout(
                            egui::Vec2::new(col_width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(col_width);
                                let resp = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(label)
                                            .font(label_font.clone())
                                            .color(rows.p.foreground),
                                    )
                                    .truncate(),
                                );
                                if pointer_in(ui, resp.rect) {
                                    let full_w = cached_no_wrap_galley(
                                        ui.painter(),
                                        label,
                                        label_font.clone(),
                                        rows.p.foreground,
                                    )
                                    .size()
                                    .x;
                                    if full_w > col_width + 1.0 {
                                        tooltip(resp, rows.p, label, None);
                                    }
                                }
                                ui.add_space(6.0);
                                let hint = format!("No limit, or {example}");
                                let style = FieldStyle { mono: true, ..Default::default() };
                                edited |= text_field(ui, rows.p, id, value, &hint, col_width, style).changed();
                            },
                        );
                    }
                });
            }
        };
        pair(rows.ui, [
            ("ws_sandbox_memory", "Memory (at least 16M)", "4G, 25%", &mut current.memory),
            ("ws_sandbox_cpu", "CPU (cores or percent)", "2, 50%", &mut current.cpu),
        ]);
        rows.ui.add_space(14.0);
        pair(rows.ui, [
            ("ws_sandbox_swap", "Swap (0 disables swap)", "0, 2G", &mut current.swap),
            ("ws_sandbox_tasks", "Processes and threads (at least 16)", "512", &mut current.tasks),
        ]);

        if edited {
            current.error = None;
            let changed = current.memory != saved.memory
                || current.cpu != saved.cpu
                || current.swap != saved.swap
                || current.tasks != saved.tasks;
            *draft = changed.then_some(current.clone());
        }

        if let Some(err) = draft.as_ref().and_then(|d| d.error.as_deref()) {
            rows.ui.add_space(12.0);
            notice(rows.ui, rows.p, Icon::CircleAlert, Tone::Danger, err);
        }

        if draft.is_some() {
            rows.ui.add_space(16.0);
            let (save, discard) = rows
                .ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let save = busy_button(TextButton::new(ButtonKind::Primary, "Save"), saving)
                        .enabled(!saving)
                        .show(ui, rows.p)
                        .clicked();
                    let discard = TextButton::new(ButtonKind::Secondary, "Discard").show(ui, rows.p).clicked();
                    (save, discard)
                })
                .inner;
            if discard {
                *draft = None;
            } else if save {
                let d = draft.as_mut().unwrap();
                match d.patch() {
                    Ok(patch) => rows.patch = Some(patch),
                    Err(msg) => d.error = Some(msg.to_owned()),
                }
            }
        }
    })
}

impl WorkspaceSandboxLimitsDraft {
    fn patch(&mut self) -> Result<Value, &'static str> {
        let percent = |s: &str| s.strip_suffix('%').is_some_and(|n| {
            !n.starts_with(['0', '+']) && n.parse::<u8>().is_ok_and(|n| (1..=100).contains(&n))
        });
        let decimal = |s: &str| {
            let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            let valid = s.split_once('.').map_or_else(|| digits(s), |(a, b)| digits(a) && digits(b));
            valid.then(|| s.parse::<f64>().ok()).flatten().filter(|n| n.is_finite())
        };
        let size = |s: &str, minimum: f64| {
            if s.is_empty() || percent(s) {
                return true;
            }
            let Some(unit) = s.chars().last().and_then(|c| "KMGT".find(c)) else { return false };
            decimal(&s[..s.len() - 1]).is_some_and(|n| {
                let bytes = n * 1024_f64.powi(unit as i32 + 1);
                (minimum..=9_007_199_254_740_991.0).contains(&bytes)
            })
        };
        let memory = self.memory.trim().to_ascii_uppercase();
        let swap = self.swap.trim().to_ascii_uppercase();
        let cpu = self.cpu.trim();
        if !size(&memory, 16.0 * 1024.0 * 1024.0) {
            return Err("Enter memory of at least 16M, a percentage from 1% to 100%, or leave it blank.");
        }
        if !cpu.is_empty() && !percent(cpu) && !decimal(cpu).is_some_and(|n| n >= 0.1 && n * 100_000.0 <= 9_007_199_254_740_991.0) {
            return Err("Enter at least 0.1 CPU cores, a percentage from 1% to 100%, or leave it blank.");
        }
        if swap != "0" && !size(&swap, 0.0) {
            return Err("Enter a swap size such as 2G, 1% to 100%, 0, or leave it blank.");
        }
        let tasks = match self.tasks.trim() {
            "" => None,
            text => Some(text.parse::<u32>().ok().filter(|&n| n >= 16 && !text.starts_with('+'))
                .ok_or("Enter a whole number from 16 to 4294967295 for processes and threads, or leave it blank.")?),
        };
        self.memory = memory;
        self.swap = swap;
        self.cpu = cpu.to_owned();
        self.tasks = tasks.map(|n| n.to_string()).unwrap_or_default();
        self.error = None;
        let value = |text: &String| (!text.is_empty()).then_some(text.clone());
        Ok(json!({ "workspaceSandbox": {
            "memory": value(&self.memory), "cpu": value(&self.cpu), "swap": value(&self.swap), "tasks": tasks,
        }}))
    }
}

/// Keep the draft until the daemon echoes the saved value, so a failed write can be retried.
fn save_draft(
    ui: &mut Ui,
    p: &Palette,
    draft: &mut Option<String>,
    saved: &str,
    error: Option<&str>,
    saving: bool,
) -> Option<String> {
    let value = draft.as_ref()?;
    if value == saved {
        *draft = None;
        return None;
    }
    ui.add_space(8.0);
    if let Some(error) = error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        ui.add_space(8.0);
    }
    let (save, discard) = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let save = ui.add_enabled_ui(error.is_none() && !saving, |ui| {
            busy_button(TextButton::new(ButtonKind::Primary, "Save"), saving).show(ui, p).clicked()
        }).inner;
        let discard = TextButton::new(ButtonKind::Secondary, "Discard").show(ui, p).clicked();
        (save, discard)
    }).inner;
    if discard {
        *draft = None;
        return None;
    }
    save.then(|| value.trim().to_owned())
}

pub(super) fn git_limits(
    ui: &mut Ui,
    p: &Palette,
    git: &crate::protocol::GitSettings,
    drafts: &mut Drafts,
    saving: bool,
) -> Option<Value> {
    let mut patch = None;
    for (key, title, hint, saved, draft) in [
        ("maxProcessesPerSecond", "Starts per second", "Limit how many Git processes the daemon starts each second.",
            git.max_processes_per_second, &mut drafts.git_rate),
        ("maxProcessConcurrency", "Concurrent processes", "Limit how many Git processes run at once.",
            git.max_process_concurrency, &mut drafts.git_concurrency),
    ] {
        let Some(saved) = saved else { continue };
        row_rule(ui, p);
        ui.push_id(key, |ui| {
            let saved = saved.to_string();
            let mut text = draft.clone().unwrap_or_else(|| saved.clone());
            let mut entered = false;
            setting_row(ui, p, title, hint, |ui| {
                let field_w = ui.available_width().min(ui_row(112.0));
                let resp = text_field(ui, p, key, &mut text, "Limit", field_w, FieldStyle { mono: true, ..Default::default() });
                if resp.changed() {
                    *draft = Some(text.clone());
                }
                entered = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
            let limit = text.trim().parse::<u64>().ok().filter(|n| (1..=9_007_199_254_740_991).contains(n));
            let error = limit.is_none().then_some("Enter a whole number between 1 and 9,007,199,254,740,991.");
            let submitted = save_draft(ui, p, draft, &saved, error, saving).is_some()
                || (entered && !saving && error.is_none() && draft.as_deref().is_some_and(|v| v != saved));
            if submitted && let Some(limit) = limit {
                *draft = Some(limit.to_string());
                patch = Some(json!({ "git": { key: limit } }));
            }
        });
    }
    patch
}

fn terminal_hooks(rows: &mut Rows<'_>, on: &mut bool, pending: &mut Option<bool>) {
    rows.separate();
    let title = "Terminal agent hooks";
    let hint = "Get status and notifications from agents started in terminals.";
    setting_row(rows.ui, rows.p, title, hint, |ui| {
        let mut next = *on;
        if toggle_switch(ui, rows.p, &mut next, title) {
            *pending = Some(next);
        }
    });
    let Some(next) = *pending else { return };
    if next == *on {
        *pending = None;
        return;
    }
    let (question, detail, button, kind) = if next {
        (
            "Install terminal agent hooks?",
            "The daemon will edit agent configuration files on its computer to report terminal activity.",
            "Install hooks",
            ButtonKind::Primary,
        )
    } else {
        (
            "Remove terminal agent hooks?",
            "The daemon will remove its hooks from agent configuration files on its computer.",
            "Remove hooks",
            ButtonKind::Danger,
        )
    };
    if let Some(accepted) = confirm_dialog(
        rows.ui.ctx(),
        rows.p,
        "terminal_hooks",
        ui_row(420.0),
        question,
        |ui| {
            ui.add(egui::Label::new(muted(rows.p, detail)).wrap());
        },
        TextButton::new(kind, button),
    ) {
        *pending = None;
        if accepted {
            *on = next;
            rows.patch = Some(json!({ "enableTerminalAgentHooks": next }));
        }
    }
}

/// Shows the settings and changes `daemon` at once. Returns what to tell the daemon.
pub fn show(ui: &mut Ui, p: &Palette, daemon: DaemonView<'_>, level: crate::config::SettingsLevel) -> Option<Value> {
    let DaemonView { connected, supports_profiles, profile_controls, config, providers, drafts, features, saving } = daemon;
    let Some(config) = config else {
        crate::ui::settings::group_heading(ui, p, Icon::Bot, "Running agents", "Manage agent startup, cleanup and providers.");
        show_missing(ui, p, connected);
        return None;
    };

    let expert = level >= crate::config::SettingsLevel::Expert;
    let metadata = config.metadata_generation.as_ref().filter(|_| features.metadata_generation_instructions);
    let usage = config.usage.as_mut().filter(|_| features.usage_setting);
    let has_agents = (expert && config.agent_shell.is_some())
        || usage.as_ref().is_some_and(|u| u.enabled.is_some())
        || config.enable_terminal_agent_hooks.is_some()
        || config.resume_on_startup.is_some()
        || config.idle_runtime_cleanup.is_some()
        || config.auto_archive_after_merge.is_some();
    let has_prompt = config.default_system_prompt.is_some() || config.append_system_prompt.is_some();
    if !supports_profiles && !has_agents && providers.is_empty() && !expert {
        crate::ui::settings::group_heading(ui, p, Icon::Bot, "Running agents", "Manage agent startup, cleanup and providers.");
        notice(ui, p, Icon::Info, Tone::Neutral, "No standard agent settings are available on this daemon.");
        return None;
    }
    let empty = !supports_profiles && !has_agents && !has_prompt && config.tools.is_none()
        && config.workspace_sandbox.is_none() && metadata.is_none();
    if empty {
        crate::ui::settings::group_heading(ui, p, Icon::Bot, "Running agents", "Manage agent startup, cleanup and providers.");
        let why = "This daemon has no settings for running agents. Update the daemon to set them up here.";
        notice(ui, p, Icon::Info, Tone::Info, why);
    }
    // A gap goes before every section but the first.
    let mut is_below = empty;
    let mut gap = |ui: &mut Ui| {
        if std::mem::replace(&mut is_below, true) {
            section_gap(ui);
        }
    };

    let mut patch = None;
    if supports_profiles {
        gap(ui);
        patch = drafts.profiles.show(ui, p, &config.agent_profiles, providers, profile_controls.as_ref());
    }
    if has_agents {
        gap(ui);
        let about = "Changes affect everyone using this daemon.";
        if supports_profiles {
            crate::ui::settings::section_heading(ui, p, "Running agents", about);
        } else {
            crate::ui::settings::group_heading(ui, p, Icon::Bot, "Running agents", about);
        }
        let changed = rows(ui, p, |rows| {
            if expert
                && let Some(saved) = &mut config.agent_shell
            {
                let inherited = config.default_agent_shell.as_deref();
                let available = config.available_agent_shells.as_deref().unwrap_or(&[]);
                show_agent_shell_row(rows, saved, inherited, available, &mut drafts.agent_shell, saving);
            }
            rows.switch(
                &mut config.resume_on_startup,
                "Resume after a restart",
                "Automatically resume agents that were running when the daemon stopped.",
                |on| json!({ "resumeOnStartup": on }),
            );
            if config.resume_on_startup == Some(true)
                && let Some(saved) = &mut config.resume_prompt
            {
                rows.ui.add_space(8.0);
                field_label(rows.ui, p, "Resume prompt");
                let prompts = (RESUME_PROMPT, RESUME_PROMPT);
                let draft = &mut drafts.resume_prompt;
                if let Some(text) = prompt_field(rows.ui, p, "resume_prompt", saved, draft, prompts, saving) {
                    rows.patch = Some(json!({ "resumePrompt": text }));
                }
            }
            rows.switch(
                &mut config.idle_runtime_cleanup,
                "Release idle agents",
                "Stop agents after an idle hour. A new message restarts them.",
                |on| json!({ "idleRuntimeCleanup": on }),
            );
            rows.switch(
                &mut config.auto_archive_after_merge,
                "Archive merged workspaces",
                "Archive a clean workspace once its pull request is merged.",
                |on| json!({ "autoArchiveAfterMerge": on }),
            );
            if let Some(usage) = usage {
                rows.switch(
                    &mut usage.enabled,
                    "Check provider usage",
                    "Allow this daemon to check account usage for all connected devices.",
                    |on| json!({ "usage": { "enabled": on } }),
                );
            }
            if let Some(on) = &mut config.enable_terminal_agent_hooks {
                terminal_hooks(rows, on, &mut drafts.confirm_hooks);
            }
        });
        patch = patch.or(changed);
    }

    if !providers.is_empty() {
        gap(ui);
        crate::ui::settings::section_heading(ui, p, "Providers", "Choose which providers can start new agents.");
        let changed = rows(ui, p, |rows| {
            for entry in providers {
                rows.separate();
                let (note, tone) = provider_note(entry);
                let color = tone.map_or(p.foreground_muted, |tone| p.status_text(tone.color(p), p.surface1));
                let name = provider_entry_name(&entry.provider, entry.label.as_deref());
                let mut on = entry.enabled.unwrap_or(true);
                let mut toggled = false;
                let row = rows.ui.available_rect_before_wrap();
                let min_x = (row.left() + ICON_COLUMN).min(row.right());
                let beside_icon = egui::UiBuilder::new().max_rect(row.with_min_x(min_x));
                let text = rows.ui.push_id(&entry.provider, |ui| {
                    ui.scope_builder(beside_icon, |ui| {
                        setting_row_with(ui, p, (&name, &note, color), |ui| {
                            toggled = toggle_switch(ui, p, &mut on, &name);
                        })
                    })
                    .inner
                }).inner;
                let center = egui::Pos2::new(row.left() + 9.0, text.center().y);
                paint_provider(rows.ui, p, &entry.provider, center, 18.0);
                if toggled {
                    entry.enabled = Some(on);
                    rows.patch = Some(json!({ "providers": { entry.provider.as_str(): { "enabled": on } } }));
                }
                if on
                    && let Some(settings) = entry.instance_settings.as_mut()
                {
                    let mut updated: Option<(String, Value)> = None;
                    for field in &settings.fields {
                        match field {
                            ProviderConfigField::Select {
                                key,
                                label,
                                description,
                                default,
                                options,
                                visible_when,
                            } => {
                                if !settings.is_visible(visible_when.as_ref()) || options.is_empty() {
                                    continue;
                                }
                                let current = settings
                                    .values
                                    .get(key)
                                    .and_then(Value::as_str)
                                    .or(default.as_deref())
                                    .or_else(|| options.first().map(|opt| opt.value.as_str()))
                                    .unwrap_or_default()
                                    .to_owned();
                                let current_label = options
                                    .iter()
                                    .find(|opt| opt.value == current)
                                    .map_or(current.as_str(), |opt| opt.label.as_str())
                                    .to_owned();
                                let hint = description.as_deref().unwrap_or("");
                                let mut picked: Option<String> = None;
                                rows.below(label, hint, |ui| {
                                    let id = format!("provider_setting_{}_{}", entry.provider, key);
                                    let style = SelectStyle {
                                        width: Some(ui.available_width().min(ui_row(210.0))),
                                        ..Default::default()
                                    };
                                    select(ui, p, &id, &current_label, style, |ui| {
                                        for opt in options {
                                            let row = MenuRow {
                                                label: &opt.label,
                                                detail: opt.description.as_deref().unwrap_or(""),
                                                selected: opt.value == current,
                                                ..Default::default()
                                            };
                                            if menu_row(ui, p, row).clicked() {
                                                picked = Some(opt.value.clone());
                                                ui.close();
                                            }
                                        }
                                    });
                                });
                                if let Some(next_value) = picked
                                    && next_value != current
                                {
                                    updated = Some((key.clone(), Value::String(next_value)));
                                }
                            }
                            ProviderConfigField::Toggle {
                                key,
                                label,
                                description,
                                default,
                                visible_when,
                            } => {
                                if !settings.is_visible(visible_when.as_ref()) {
                                    continue;
                                }
                                let mut checked = settings
                                    .values
                                    .get(key)
                                    .and_then(Value::as_bool)
                                    .unwrap_or_else(|| default.unwrap_or(false));
                                let hint = description.as_deref().unwrap_or("");
                                let mut changed = false;
                                rows.below(label, hint, |ui| {
                                    ui.push_id((&entry.provider, key), |ui| {
                                        changed = toggle_switch(ui, p, &mut checked, label);
                                    });
                                });
                                if changed {
                                    updated = Some((key.clone(), Value::Bool(checked)));
                                }
                            }
                            ProviderConfigField::Secret { key, label, visible_when } => {
                                if !settings.is_visible(visible_when.as_ref()) {
                                    continue;
                                }
                                let is_set = settings.secret_status.get(key) == Some(&true);
                                rows.below(label, "Managed on the daemon host. Cannot be edited here.", |ui| {
                                    let state = if is_set { "Set" } else { "Missing" };
                                    let tone = if is_set { Tone::Neutral } else { Tone::Warning };
                                    let name = format!("{label}: {state}");
                                    badge(ui, p, tone, state).widget_info(|| {
                                        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &name)
                                    });
                                });
                            }
                            ProviderConfigField::Unknown => {}
                        }
                    }
                    if let Some((key, value)) = updated {
                        settings.values.insert(key, value);
                        rows.patch = Some(json!({
                            "providers": {
                                entry.provider.as_str(): {
                                    "instanceSettings": Value::Object(settings.values.clone()),
                                }
                            }
                        }));
                    }
                }
            }
        });
        patch = patch.or(changed);
    }

    if level < crate::config::SettingsLevel::Expert {
        return patch;
    }

    if let Some(metadata) = metadata {
        gap(ui);
        section_heading(ui, p, "Metadata generation", "Instructions for workspace titles, branch names, commits and pull request drafts.");
        card(ui, p, |ui| {
            let saved = &metadata.instructions;
            let draft = &mut drafts.metadata;
            let mut text = draft.clone().unwrap_or_else(|| saved.clone());
            let width = ui.available_width();
            if growing_field(ui, p, "metadata_instructions", &mut text, "Use short, descriptive titles.", width).changed() {
                *draft = Some(text);
            }
            ui.add_space(6.0);
            ui.add(egui::Label::new(muted(p, "Leave blank to use the default instructions.")).wrap());
            if let Some(value) = save_draft(ui, p, draft, saved, None, saving) {
                *draft = Some(value.clone());
                patch = Some(json!({ "metadataGeneration": { "instructions": value } }));
            }
        });
    }

    if has_prompt {
        gap(ui);
        section_heading(ui, p, "System prompt", "Added to the instructions of every agent.");
        let changed = rows(ui, p, |rows| {
            rows.switch(
                &mut config.default_system_prompt,
                "Built-in system prompt",
                "Include built-in instructions for enabled tools, including progress reporting.",
                |on| json!({ "defaultSystemPrompt": on }),
            );
            if let Some(saved) = &mut config.append_system_prompt {
                rows.separate();
                field_label(rows.ui, p, "Your instructions");
                let prompts = ("Always keep replies concise.", "");
                let draft = &mut drafts.system_prompt;
                if let Some(text) = prompt_field(rows.ui, p, "system_prompt", saved, draft, prompts, saving) {
                    rows.patch = Some(json!({ "appendSystemPrompt": text }));
                }
            }
        });
        patch = patch.or(changed);
    }

    let has_legacy_browser_tools = config.browser_tools.is_some();
    if let Some(tools) = &mut config.tools {
        gap(ui);
        section_heading(ui, p, "Tools", "Choose which built-in tools agents can use.");
        let changed = rows(ui, p, |rows| {
            rows.switch(
                &mut tools.enabled,
                "Give tools to agents",
                "Turning this off disables both built-in and plugin tools.",
                |on| json!({ "tools": { "enabled": on } }),
            );
            if tools.enabled == Some(false) {
                return;
            }
            let groups = &mut tools.groups;
            for (on, key, title, hint) in [
                (
                    &mut groups.orchestration,
                    "orchestration",
                    "Orchestration",
                    "Workspaces, other agents, terminals and scripts.",
                ),
                (&mut groups.schedules, "schedules", "Schedules", "Schedules and heartbeats."),
                (
                    &mut groups.change_requests,
                    "changeRequests",
                    "Pull requests",
                    "Monitor pull requests and merge requests.",
                ),
                (
                    &mut groups.browser,
                    "browser",
                    "Browser",
                    "Agents can use your signed-in browser tabs. Enable only for trusted agents.",
                ),
            ] {
                rows.switch(on, title, hint, |on| {
                    if key == "browser" {
                        browser_tools_patch(on, has_legacy_browser_tools)
                    } else {
                        json!({ "tools": { "groups": { key: on } } })
                    }
                });
            }
        });
        patch = patch.or(changed);
    }

    if let Some(ws) = &config.workspace_sandbox {
        gap(ui);
        let changed = show_workspace_sandbox_section(
            ui,
            p,
            ws,
            &mut drafts.workspace_sandbox_limits,
            saving,
        );
        patch = patch.or(changed);
    }
    patch
}

/// What the daemon found out about a provider.
fn provider_note(entry: &ProviderSnapshotEntry) -> (String, Option<Tone>) {
    if entry.enabled == Some(false) {
        return ("Off".to_owned(), None);
    }
    match (entry.error.as_deref(), entry.status.as_deref()) {
        (Some(error), _) => (error.lines().next().unwrap_or_default().to_owned(), Some(Tone::Danger)),
        (None, Some("loading")) => ("Looking for models".to_owned(), None),
        (None, Some("unavailable")) => ("Not installed".to_owned(), None),
        _ => {
            let models = entry.models.as_ref().map_or(0, Vec::len);
            (if models == 0 { "No models".to_owned() } else { plural(models, "model") }, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ToolGroups, ToolSettings};
    use crate::theme::ThemeKind;
    use egui::{Pos2, Rect, Vec2};

    use crate::config::SettingsLevel;

    struct Page {
        git_page: bool,
        saving: bool,
        level: SettingsLevel,
        ctx: egui::Context,
        features: crate::protocol::ServerFeatures,
        connected: bool,
        config: Option<DaemonConfig>,
        providers: Vec<ProviderSnapshotEntry>,
        drafts: Drafts,
        controls: Vec<(String, Pos2)>,
        patches: Vec<Value>,
        time: f64,
    }

    impl Page {
        fn new(config: Option<DaemonConfig>) -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let codex = ProviderSnapshotEntry {
                provider: "codex".into(),
                label: Some("Codex".into()),
                enabled: Some(true),
                ..Default::default()
            };
            let mut page = Self {
                ctx,
                git_page: false,
                saving: false,
                level: SettingsLevel::Expert,
                features: Default::default(),
                connected: true,
                config,
                providers: vec![codex],
                drafts: Drafts::default(),
                controls: Vec::new(),
                patches: Vec::new(),
                time: 0.0,
            };
            page.pass(Vec::new());
            page
        }

        fn pass(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 1600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut patch = None;
            let mut output = self.ctx.run_ui(input, |ui| {
                ui.set_width(660.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                let daemon = DaemonView {
                    features: self.features,
                    saving: self.saving,
                    connected: self.connected,
                    profile_controls: None,
                    supports_profiles: self.connected && self.config.as_ref().is_some_and(|c| !c.agent_profiles.is_empty()),
                    config: self.config.as_mut(),
                    providers: &mut self.providers,
                    drafts: &mut self.drafts,
                };
                let p = Palette::for_theme(ThemeKind::Light);
                patch = if self.git_page {
                    let git = daemon.config.as_deref().unwrap().git.as_ref().unwrap();
                    git_limits(ui, &p, git, daemon.drafts, self.saving)
                } else {
                    show(ui, &p, daemon, self.level)
                };
            });
            let update = output.platform_output.accesskit_update.take().expect("accessible names");
            output.drop_without_applying_deltas();
            let named = |(_, node): &(_, egui::accesskit::Node)| {
                let at = node.bounds()?;
                let center = Pos2::new((at.x0 + at.x1) as f32, (at.y0 + at.y1) as f32) * 0.5;
                Some((node.label().or_else(|| node.value())?.to_owned(), center))
            };
            self.controls = update.nodes.iter().filter_map(named).collect();
            self.patches.extend(patch);
        }

        fn shows(&self, name: &str) -> bool {
            self.controls.iter().any(|(control, _)| control == name)
        }

        fn click(&mut self, name: &str) {
            let pos = self.controls.iter().find(|(control, _)| control == name);
            let pos = pos.unwrap_or_else(|| panic!("no {name} in {:?}", self.controls)).1;
            self.time += 1.0;
            self.pass(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.pass(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            self.pass(Vec::new());
        }
    }

    #[test]
    fn host_controls_follow_capabilities_and_level() {
        let mut page = Page::new(Some(serde_json::from_value(json!({
            "usage": { "enabled": true },
            "metadataGeneration": { "providers": [] }
        })).unwrap()));
        assert!(!page.shows("Check provider usage"));
        assert!(!page.shows("Metadata generation"));
        assert!(!page.shows("Terminal agent hooks"));
        page.features = serde_json::from_value(json!({
            "usageSetting": true, "metadataGenerationInstructions": true
        })).unwrap();
        page.level = SettingsLevel::Standard;
        page.pass(vec![]);
        assert!(!page.shows("Metadata generation"));
        page.click("Check provider usage");
        assert_eq!(page.patches, [json!({"usage": {"enabled": false}})]);
        assert_eq!(page.config.as_ref().unwrap().usage.unwrap().enabled, Some(false));

        page.level = SettingsLevel::Experimental;
        page.drafts.metadata = Some("  Keep titles short.  ".into());
        page.pass(vec![]);
        assert!(page.shows("Metadata generation"));
        page.click("Save");
        let change = json!({"metadataGeneration": {"instructions": "Keep titles short."}});
        assert_eq!(page.patches.last(), Some(&change));
        assert!(page.drafts.metadata.is_some());
        page.saving = true;
        page.click("Save");
        assert_eq!(page.patches.len(), 2, "a second click waits for the answer");
        page.saving = false;
        page.config = Some(serde_json::from_value(change).unwrap());
        page.pass(vec![]);
        assert!(page.drafts.metadata.is_none());
        page.drafts.metadata = Some("  ".into());
        page.pass(vec![]);
        page.click("Save");
        assert_eq!(page.patches.last(), Some(&json!({"metadataGeneration": {"instructions": ""}})));
    }

    #[test]
    fn terminal_hooks_require_confirmation_in_both_directions() {
        let mut page = Page::new(Some(serde_json::from_value(json!({"enableTerminalAgentHooks": false})).unwrap()));
        page.level = SettingsLevel::Standard;
        page.click("Terminal agent hooks");
        page.click("Cancel");
        assert!(page.patches.is_empty());
        for (button, value) in [("Install hooks", true), ("Remove hooks", false)] {
            page.click("Terminal agent hooks");
            assert_eq!(page.config.as_ref().unwrap().enable_terminal_agent_hooks, Some(!value));
            page.click(button);
            assert_eq!(page.patches.last(), Some(&json!({"enableTerminalAgentHooks": value})));
            assert_eq!(page.config.as_ref().unwrap().enable_terminal_agent_hooks, Some(value));
        }
    }

    #[test]
    fn git_limits_validate_and_patch_one_field_at_a_time() {
        let mut page = Page::new(Some(serde_json::from_value(json!({
            "git": {"maxProcessesPerSecond": 64, "maxProcessConcurrency": 8}
        })).unwrap()));
        page.git_page = true;
        for bad in ["0", "-1", "1.5", "", "9007199254740992"] {
            page.drafts.git_rate = Some(bad.into());
            page.pass(vec![]);
            page.click("Save");
            assert!(page.patches.is_empty());
        }
        page.drafts.git_rate = Some(" 32 ".into());
        page.pass(vec![]);
        page.click("Save");
        assert_eq!(page.patches, [json!({"git": {"maxProcessesPerSecond": 32}})]);
        assert_eq!(page.drafts.git_rate.as_deref(), Some("32"));
        page.click("Discard");
        page.drafts.git_concurrency = Some("4".into());
        page.pass(vec![]);
        page.click("Save");
        let change = json!({"git": {"maxProcessConcurrency": 4}});
        assert_eq!(page.patches.last(), Some(&change));
        page.config = Some(serde_json::from_value(change).unwrap());
        page.pass(vec![]);
        assert!(page.drafts.git_concurrency.is_none());
        assert!(!page.shows("Starts per second"));
    }

    fn full() -> DaemonConfig {
        let on = Some(true);
        DaemonConfig {
            tools: Some(ToolSettings {
                enabled: on,
                groups: ToolGroups { orchestration: on, schedules: on, change_requests: on, browser: Some(false) },
            }),
            auto_archive_after_merge: Some(false),
            idle_runtime_cleanup: on,
            resume_on_startup: Some(false),
            resume_prompt: Some(RESUME_PROMPT.into()),
            default_system_prompt: Some(false),
            append_system_prompt: Some(String::new()),
            agent_shell: Some(None),
            default_agent_shell: Some("/bin/bash".into()),
            available_agent_shells: Some(vec!["/bin/bash".into(), "/bin/sh".into(), "/bin/zsh".into()]),
            ..Default::default()
        }
    }

    #[test]
    fn profiles_edit_duplicate_and_retry_without_replacing_the_saved_list() {
        let config = serde_json::from_value(json!({"agentProfiles":[
            {"id":"one","name":"Review","provider":"local","notes":"Changes","systemPrompt":"Keep","future":42},
            {"id":"two","name":"Other","provider":"local","icon":"book"}
        ]})).unwrap();
        let mut page = Page::new(Some(config));
        assert!(page.shows("New profile"));
        page.click("More actions for Review");
        page.click("Duplicate");
        page.click("Save profile");
        let list = &page.patches[0]["agentProfiles"];
        assert_eq!(list[1]["name"], "Review copy");
        assert_ne!(list[1]["id"], "one");
        assert_eq!(list[1]["future"], 42);
        assert_eq!(list[2]["icon"], "book");
        page.drafts.profiles.finish(Some("Denied".into()));
        page.pass(Vec::new());
        assert!(page.shows("Save profile"));
        page.click("Save profile");
        assert_eq!(page.patches[0], page.patches[1]);
        assert_eq!(page.config.as_ref().unwrap().agent_profiles.len(), 2);
        page.drafts.profiles.finish(None);
        page.pass(Vec::new());
        page.click("Edit");
        page.click("Save profile");
        assert_eq!(page.patches[2]["agentProfiles"][0]["id"], "one");
        assert_eq!(page.patches[2]["agentProfiles"][0]["systemPrompt"], "Keep");
    }

    #[test]
    fn profile_move_preserves_other_entries_until_the_daemon_confirms() {
        let profiles = json!([
            {"id":"a","name":"Review","provider":"local","options":{"fast":true}},
            {"id":"b","name":"Edit","provider":"local","future":12},
            {"id":"c","name":"Check","provider":"local"}
        ]);
        let config = serde_json::from_value(json!({"agentProfiles":profiles})).unwrap();
        let mut page = Page::new(Some(config));
        page.click("More actions for Review");
        page.click("Move down");
        assert_eq!(page.patches, vec![json!({"agentProfiles":[profiles[1], profiles[0], profiles[2]]})]);
        page.click("More actions for Check");
        page.click("Move up");
        assert_eq!(page.patches[1], json!({"agentProfiles":[profiles[0], profiles[2], profiles[1]]}));
        assert_eq!(json!(page.config.unwrap().agent_profiles), profiles);
    }

    #[test]
    fn profile_removal_requires_a_separate_confirmation_click() {
        let config = serde_json::from_value(json!({"agentProfiles":[
            {"id":"one","name":"Review","provider":"local"}
        ]})).unwrap();
        let mut page = Page::new(Some(config));
        // Treat clicks on both buttons as a double-click even when the dialog moves.
        page.ctx.options_mut(|o| {
            o.input_options.max_double_click_delay = 2.0;
            o.input_options.max_click_dist = 2000.0;
        });
        page.click("More actions for Review");
        page.click("Delete");
        page.pass(Vec::new());
        assert!(page.shows("Delete profile"));
        page.click("Delete profile");
        assert!(page.shows("Delete profile"));
        page.ctx.options_mut(|o| o.input_options = Default::default());
        assert!(page.patches.is_empty());
        page.click("Cancel");
        assert!(page.patches.is_empty());
        page.click("More actions for Review");
        page.click("Delete");
        page.pass(Vec::new());
        page.click("Delete profile");
        assert_eq!(page.patches, vec![json!({"agentProfiles":[]})]);
    }

    #[test]
    fn workspace_sandbox_deserializes_absent_and_present() {
        let absent: DaemonConfig = serde_json::from_value(json!({})).unwrap();
        assert_eq!(absent.workspace_sandbox, None);

        let present: DaemonConfig = serde_json::from_value(json!({
            "workspaceSandbox": {
                "mode": "cgroup",
                "activeBackend": "cgroup",
                "enforcesResourceLimits": true,
                "memory": "4G",
                "swap": "0",
                "cpu": "50%",
                "tasks": 256,
            }
        }))
        .unwrap();
        let ws = present.workspace_sandbox.expect("workspace_sandbox present");
        assert_eq!(ws.mode, "cgroup");
        assert_eq!(ws.active_backend.as_deref(), Some("cgroup"));
        assert_eq!(ws.enforces_resource_limits, Some(true));
        assert_eq!(ws.memory.as_deref(), Some("4G"));
        assert_eq!(ws.swap.as_deref(), Some("0"));
        assert_eq!(ws.cpu.as_deref(), Some("50%"));
        assert_eq!(ws.tasks, Some(256));
    }

    #[test]
    fn workspace_limits_validate_sizes_percentages_and_counts() {
        let mut draft = WorkspaceSandboxLimitsDraft::default();
        for (memory, cpu, swap, tasks) in [
            ("15M", "", "", ""), ("101%", "", "", ""), ("", "0.09", "", ""),
            ("", "NaN", "", ""), ("", "", "4GB", ""), ("", "", "", "15"),
        ] {
            draft.memory = memory.into();
            draft.cpu = cpu.into();
            draft.swap = swap.into();
            draft.tasks = tasks.into();
            assert!(draft.patch().is_err());
        }
        draft.tasks.clear();
        draft.memory = "16m".into();
        assert_eq!(draft.patch().unwrap()["workspaceSandbox"],
            json!({"memory": "16M", "cpu": null, "swap": null, "tasks": null}));
    }

    #[test]
    fn workspace_sandbox_limits_draft_saves_patch() {
        let mut cfg = full();
        cfg.workspace_sandbox = Some(WorkspaceSandboxSettings {
            mode: "cgroup".into(),
            active_backend: Some("cgroup".into()),
            enforces_resource_limits: Some(true),
            ..Default::default()
        });
        let mut page = Page::new(Some(cfg));
        page.drafts.workspace_sandbox_limits = Some(WorkspaceSandboxLimitsDraft {
            memory: "2G".into(),
            cpu: "50%".into(),
            swap: "0".into(),
            tasks: "128".into(),
            error: None,
        });
        page.pass(Vec::new());
        page.click("Save");
        page.pass(Vec::new());
        assert!(page.drafts.workspace_sandbox_limits.is_some());
        let ws = page.config.as_mut().unwrap().workspace_sandbox.as_mut().unwrap();
        assert!(ws.memory.is_none());
        ws.memory = Some("2G".into());
        ws.cpu = Some("50%".into());
        ws.swap = Some("0".into());
        ws.tasks = Some(128);
        page.pass(Vec::new());
        assert!(page.drafts.workspace_sandbox_limits.is_none());
        assert_eq!(
            page.patches,
            [json!({
                "workspaceSandbox": {
                    "memory": "2G",
                    "cpu": "50%",
                    "swap": "0",
                    "tasks": 128,
                }
            })]
        );
    }

    #[test]
    fn agent_shell_deserializes_absent_null_and_path() {
        let absent: DaemonConfig = serde_json::from_value(json!({})).unwrap();
        assert_eq!(absent.agent_shell, None);

        let inherited: DaemonConfig = serde_json::from_value(json!({
            "agentShell": null,
            "defaultAgentShell": "/bin/zsh",
            "availableAgentShells": ["/bin/bash", "/bin/zsh"],
        }))
        .unwrap();
        assert_eq!(inherited.agent_shell, Some(None));
        assert_eq!(inherited.default_agent_shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(
            inherited.available_agent_shells.as_deref(),
            Some(&["/bin/bash".to_owned(), "/bin/zsh".to_owned()][..])
        );

        let explicit: DaemonConfig =
            serde_json::from_value(json!({ "agentShell": "/bin/bash" })).unwrap();
        assert_eq!(explicit.agent_shell, Some(Some("/bin/bash".into())));
    }

    #[test]
    fn agent_shell_custom_draft_saves_and_clears() {
        let mut page = Page::new(Some(full()));
        page.drafts.agent_shell = Some("  /usr/local/bin/bash  ".into());
        page.pass(Vec::new());
        page.click("Save");
        assert_eq!(page.patches, [json!({ "agentShell": "/usr/local/bin/bash" })]);
        assert_eq!(page.config.as_ref().unwrap().agent_shell, Some(Some("/usr/local/bin/bash".into())));

        page.drafts.agent_shell = Some("   ".into());
        page.pass(Vec::new());
        page.click("Save");
        assert_eq!(
            page.patches,
            [json!({ "agentShell": "/usr/local/bin/bash" }), json!({ "agentShell": null })]
        );
        assert_eq!(page.config.as_ref().unwrap().agent_shell, Some(None));
    }

    #[test]
    fn a_switch_changes_only_its_own_setting() {
        let mut page = Page::new(Some(full()));
        for name in ["Resume after a restart", "Release idle agents", "Built-in system prompt", "Browser", "Codex"] {
            page.click(name);
        }
        let expected = [
            json!({ "resumeOnStartup": true }),
            json!({ "idleRuntimeCleanup": false }),
            json!({ "defaultSystemPrompt": true }),
            json!({ "tools": { "groups": { "browser": true } } }),
            json!({ "providers": { "codex": { "enabled": false } } }),
        ];
        assert_eq!(page.patches, expected);
        assert_eq!(page.config.as_ref().unwrap().idle_runtime_cleanup, Some(false), "shows at once");
        page.click("Give tools to agents");
        assert!(!page.shows("Browser"), "groups do nothing while tools are off");
    }

    #[test]
    fn settings_the_daemon_does_not_have_are_left_out() {
        let page = Page::new(Some(DaemonConfig { auto_archive_after_merge: Some(true), ..Default::default() }));
        assert!(page.shows("Archive merged workspaces"));
        assert!(!page.shows("Resume after a restart") && !page.shows("Give tools to agents"));
        let why = "This daemon has no settings for running agents. Update the daemon to set them up here.";
        assert!(!page.shows(why));
        assert!(Page::new(Some(DaemonConfig::default())).shows(why), "a daemon without any says why");
        let page = Page::new(None);
        assert!(!page.shows("Codex"), "without a connection nothing can be changed");
    }

    #[test]
    fn settings_on_their_way_are_not_called_unreachable() {
        let mut page = Page::new(None);
        let offline = "Connect in Settings → Connection to manage daemon settings.";
        assert!(!page.shows(offline) && page.shows("Loading daemon settings"));
        page.connected = false;
        page.pass(Vec::new());
        assert!(page.shows(offline) && !page.shows("Loading daemon settings"));
    }

    #[test]
    fn a_prompt_is_sent_when_it_is_saved() {
        let mut page = Page::new(Some(full()));
        assert!(!page.shows("Save"));
        page.drafts.system_prompt = Some("Be brief.".into());
        page.pass(Vec::new());
        page.click("Discard");
        assert!(page.patches.is_empty() && !page.shows("Save"));
        page.drafts.system_prompt = Some("Be brief.".into());
        page.pass(Vec::new());
        page.click("Save");
        assert_eq!(page.patches, [json!({ "appendSystemPrompt": "Be brief." })]);
        assert!(!page.shows("Save"));
    }

    #[test]
    fn an_empty_resume_prompt_goes_back_to_the_default() {
        let mut page = Page::new(Some(DaemonConfig {
            resume_on_startup: Some(true),
            resume_prompt: Some("Go on.".into()),
            ..Default::default()
        }));
        page.drafts.resume_prompt = Some(" ".into());
        page.pass(Vec::new());
        page.click("Save");
        assert_eq!(page.patches, [json!({ "resumePrompt": RESUME_PROMPT })]);
    }

    #[test]
    fn legacy_browser_tools_config_normalizes_and_patches_both_fields() {
        let cfg = serde_json::from_value::<DaemonConfig>(json!({
            "browserTools": { "enabled": true }
        }))
        .unwrap()
        .normalize();
        assert_eq!(cfg.tools.unwrap().groups.browser, Some(true));
        let mut page = Page::new(Some(cfg));
        assert!(page.shows("Browser"));
        page.click("Browser");
        assert_eq!(
            page.patches,
            [json!({
                "tools": { "groups": { "browser": false } },
                "browserTools": { "enabled": false }
            })]
        );
    }

    #[test]
    fn a_provider_says_why_it_cannot_be_used() {
        let entry = |enabled, status: &str, error: Option<&str>| ProviderSnapshotEntry {
            enabled: Some(enabled),
            status: Some(status.into()),
            error: error.map(Into::into),
            ..Default::default()
        };
        assert_eq!(provider_note(&entry(false, "unavailable", None)).0, "Off");
        assert_eq!(provider_note(&entry(true, "unavailable", None)).0, "Not installed");
        let failed = provider_note(&entry(true, "error", Some("No login\nat x.js")));
        assert_eq!(failed.0, "No login");
        assert!(failed.1.is_some());
    }

    #[test]
    fn provider_instance_settings_deserialize_unknown_fields_and_render_select_patch() {
        let entry: ProviderSnapshotEntry = serde_json::from_value(json!({
            "provider": "antigravity",
            "label": "Antigravity",
            "enabled": true,
            "status": "ready",
            "instanceSettings": {
                "fields": [
                    {
                        "type": "select",
                        "key": "queuedMessages",
                        "label": "Queued messages",
                        "description": "How Antigravity handles messages sent while a turn is running.",
                        "default": "queue",
                        "options": [
                            { "value": "queue", "label": "Queue", "description": "Wait until the current turn finishes." },
                            { "value": "send-immediately", "label": "Send immediately", "description": "Deliver after the active step." }
                        ]
                    },
                    {
                        "type": "toggle",
                        "key": "extraFlag",
                        "label": "Extra flag",
                        "default": false
                    },
                    {
                        "type": "directory",
                        "key": "home",
                        "label": "Config folder"
                    },
                    {
                        "type": "futureWidget",
                        "key": "unknown",
                        "label": "Unknown"
                    }
                ],
                "values": {
                    "preservedKey": "keep-me"
                }
            }
        }))
        .unwrap();
        assert_eq!(entry.instance_settings.as_ref().unwrap().fields.len(), 4);

        let mut page = Page::new(Some(DaemonConfig::default()));
        page.providers = vec![entry];
        page.pass(Vec::new());
        assert!(page.shows("Queue"), "default select label should render");
        assert!(page.shows("Extra flag"), "toggle field should render");

        page.click("Extra flag");
        assert_eq!(
            page.patches,
            [json!({
                "providers": {
                    "antigravity": {
                        "instanceSettings": {
                            "preservedKey": "keep-me",
                            "extraFlag": true
                        }
                    }
                }
            })]
        );

        // What this window cannot enter is named, with whether it is there.
        let secret = json!({ "type": "secret", "key": "apiKey", "label": "API key", "visibleWhen": { "key": "extraFlag", "equals": true } });
        let settings = page.providers[0].instance_settings.as_mut().unwrap();
        settings.fields.push(serde_json::from_value(secret).unwrap());
        page.pass(Vec::new());
        assert!(page.shows("API key: Missing"));
        let settings = page.providers[0].instance_settings.as_mut().unwrap();
        settings.secret_status.insert("apiKey".to_owned(), true);
        page.pass(Vec::new());
        assert!(page.shows("API key: Set"));

        // Open the select menu and pick "Send immediately".
        page.click("Queue");
        page.pass(Vec::new());
        page.click("Send immediately");
        assert_eq!(
            page.patches.last(),
            Some(&json!({
                "providers": {
                    "antigravity": {
                        "instanceSettings": {
                            "preservedKey": "keep-me",
                            "extraFlag": true,
                            "queuedMessages": "send-immediately"
                        }
                    }
                }
            })),
            "controls={:?}",
            page.controls
        );
        assert!(page.shows("Send immediately"));
    }

    #[test]
    fn provider_instance_settings_respect_visible_when_and_disabled_provider() {
        let entry: ProviderSnapshotEntry = serde_json::from_value(json!({
            "provider": "claude",
            "label": "Claude",
            "enabled": true,
            "instanceSettings": {
                "fields": [
                    {
                        "type": "toggle",
                        "key": "shareStaticConfig",
                        "label": "Share instructions",
                        "default": false,
                        "visibleWhen": { "key": "configDir", "equals": { "mode": "managed" } }
                    }
                ],
                "values": {}
            }
        }))
        .unwrap();

        let mut page = Page::new(Some(DaemonConfig::default()));
        page.providers = vec![entry];
        page.pass(Vec::new());
        assert!(!page.shows("Share instructions"), "hidden when condition is unmet");

        page.providers[0]
            .instance_settings
            .as_mut()
            .unwrap()
            .values
            .insert("configDir".into(), json!({ "mode": "managed" }));
        page.pass(Vec::new());
        assert!(page.shows("Share instructions"), "shown once condition matches");

        page.providers[0].enabled = Some(false);
        page.pass(Vec::new());
        assert!(!page.shows("Share instructions"), "hidden when provider is disabled");
    }
}
