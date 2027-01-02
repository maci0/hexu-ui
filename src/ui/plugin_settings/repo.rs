use super::*;
use crate::ui::widgets::{badge, confirm_dialog, text_field};
use crossbeam_channel::Receiver;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

fn has_entries(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    }
}

fn format_entries(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .filter(|s| !s.trim().is_empty())
                .collect();
            parts.join(", ")
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| match v {
                    Value::Bool(true) => k.clone(),
                    Value::String(s) if !s.trim().is_empty() => format!("{k}: {}", s.trim()),
                    other => format!("{k}: {other}"),
                })
                .collect();
            parts.join(", ")
        }
        other => other.to_string(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Plugin {
    id: String,
    name: String,
    relative_path: String,
    adapter: String,
    fingerprint: String,
    has_server: bool,
    has_client: bool,
    installed: bool,
    permissions: Value,
    capabilities: Value,
}

#[derive(Deserialize)]
struct Preview {
    local: bool,
    plugins: Vec<Plugin>,
}

enum Outcome {
    Folder(Option<String>),
    Found(Preview),
    Staged(String, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerKind {
    Folder,
    Discover,
    Stage(bool),
}

impl WorkerKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Folder => "Waiting for folder selection",
            Self::Discover => "Reading repository",
            Self::Stage(true) => "Linking plugin",
            Self::Stage(false) => "Preparing plugin",
        }
    }
}

#[derive(Clone, Default)]
struct Form {
    open: bool,
    page: usize,
    source: String,
    preview: Option<Arc<Preview>>,
    confirm: Option<(usize, bool)>,
    worker: Option<Receiver<Result<Outcome, String>>>,
    worker_kind: Option<WorkerKind>,
    error: Option<String>,
}

fn run<T: serde::de::DeserializeOwned>(server: &str, args: &[&str]) -> Result<T, String> {
    if cfg!(test) {
        return Err("No host CLI in tests".into());
    }
    let home = crate::places::paseo_home().ok_or("Daemon home unavailable")?;
    if !std::fs::read_to_string(home.join("server-id")).is_ok_and(|id| id.trim() == server) {
        return Err("The connected daemon does not match the local daemon home.".into());
    }
    let output = crate::host::command(&crate::hexu_cli::program(), &[])
        .args(["plugin", "--json", "--home"])
        .arg(home)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not launch hexu. {e}"))?;
    if !output.status.success() {
        return Err(crate::hexu_cli::error_detail(&String::from_utf8_lossy(
            &output.stderr,
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid plugin reply. {e}"))
}

impl Form {
    fn invalidate(&mut self) {
        self.preview = None;
        self.page = 0;
        self.confirm = None;
        self.error = None;
        self.worker = None;
        self.worker_kind = None;
    }

    fn start(
        &mut self,
        ui: &Ui,
        kind: WorkerKind,
        job: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ui.ctx().clone();
        self.error = None;
        self.worker = Some(rx);
        self.worker_kind = Some(kind);
        std::thread::spawn(move || {
            let _ = tx.send(job());
            crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Conversation]);
        });
    }

    fn take_result(&mut self) -> Option<PluginAction> {
        let result = match self.worker.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(crossbeam_channel::TryRecvError::Empty) => return None,
            Err(_) => Err("Plugin worker stopped.".into()),
        };
        self.worker = None;
        self.worker_kind = None;
        match result {
            Ok(Outcome::Folder(Some(folder))) => {
                self.invalidate();
                self.source = folder;
            }
            Ok(Outcome::Folder(None)) => {}
            Ok(Outcome::Found(data)) => self.preview = Some(Arc::new(data)),
            Ok(Outcome::Staged(path, true)) => return Some(PluginAction::EnableAndInstall(path)),
            Ok(Outcome::Staged(path, false)) => return Some(PluginAction::Install(path)),
            Err(e) => self.error = Some(e),
        }
        None
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    view: PluginsView<'_>,
    host: &str,
    action: &mut SettingsAction,
) {
    let key = ui.make_persistent_id(("repo", host));
    let mut form = ui
        .data_mut(|d| d.remove_temp::<Form>(key))
        .unwrap_or_default();
    if !view.gallery.busy()
        && let Some(install) = form.take_result()
    {
        action.plugin_action = Some(install);
    }
    let busy = form.worker.is_some() || view.gallery.busy();
    if TextButton::new(
        ButtonKind::Secondary,
        if form.open {
            "Close repository"
        } else {
            "Add from repo / folder"
        },
    )
    .icon(if form.open { Icon::X } else { Icon::FolderGit2 })
    .enabled(!busy)
    .show(ui, p)
    .clicked()
    {
        form.open = !form.open;
        if !form.open {
            form.confirm = None;
        }
    }
    if form.open {
        ui.add_space(8.0);
        card(ui, p, |ui| {
            crate::ui::settings::field_label(ui, p, "Folder, GitHub owner/repo or Git URL");
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Use ?path=subfolder for a directory and #ref for a Git revision.",
                ))
                .wrap(),
            );
            ui.add_space(8.0);
            let mut discover = false;
            ui.add_enabled_ui(!busy, |ui| {
                let field = text_field(
                    ui,
                    p,
                    "source",
                    &mut form.source,
                    "~/Projects/gust",
                    ui.available_width(),
                    Default::default(),
                );
                if field.changed() {
                    form.invalidate();
                }
                if field.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && !form.source.trim().is_empty()
                {
                    discover = true;
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                    #[cfg(any(target_os = "linux", windows))]
                    if TextButton::new(ButtonKind::Secondary, "Choose folder")
                        .show(ui, p)
                        .clicked()
                    {
                        form.start(ui, WorkerKind::Folder, || {
                            crate::file_dialog::plugin_folder().map(Outcome::Folder)
                        });
                    }
                    if let Some(dir) = view.workspace_folder
                        && TextButton::new(ButtonKind::Secondary, "Active workspace")
                            .show(ui, p)
                            .clicked()
                    {
                        form.invalidate();
                        form.source = dir.to_owned();
                    }
                    let source = form.source.trim();
                    if TextButton::new(ButtonKind::Primary, "Discover")
                        .enabled(!source.is_empty())
                        .show(ui, p)
                        .clicked()
                    {
                        discover = true;
                    }
                });
            });
            if discover {
                let src = form.source.trim().to_owned();
                if !src.is_empty() {
                    let host = host.to_owned();
                    form.invalidate();
                    form.start(ui, WorkerKind::Discover, move || {
                        run(&host, &["discover", "--", &src]).map(Outcome::Found)
                    });
                }
            }
            if form.worker.is_some() {
                ui.add_space(8.0);
                let label = form.worker_kind.unwrap_or(WorkerKind::Discover).label();
                loading_row(ui, p, label);
            }
            if let Some(e) = &form.error {
                ui.add_space(8.0);
                notice(ui, p, Icon::CircleAlert, Tone::Danger, e);
            }
        });
        if let Some(preview) = form.preview.clone() {
            if preview.plugins.is_empty() {
                ui.add_space(8.0);
                let empty = if preview.local {
                    "No plugins found in this folder."
                } else {
                    "No plugins found in this repository."
                };
                card(ui, p, |ui| {
                    ui.label(muted(p, empty));
                });
            }
            const PAGE: usize = 4;
            let pages = preview.plugins.len().div_ceil(PAGE);
            form.page = form.page.min(pages.saturating_sub(1));
            if pages > 1 {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                    if TextButton::new(ButtonKind::Secondary, "Previous")
                        .enabled(form.page > 0)
                        .show(ui, p)
                        .clicked()
                    {
                        form.page -= 1;
                    }
                    ui.label(muted(
                        p,
                        format!(
                            "Page {} of {pages} · {}",
                            form.page + 1,
                            plural(preview.plugins.len(), "plugin")
                        ),
                    ));
                    if TextButton::new(ButtonKind::Secondary, "Next")
                        .enabled(form.page + 1 < pages)
                        .show(ui, p)
                        .clicked()
                    {
                        form.page += 1;
                    }
                });
            }
            for (i, plugin) in preview
                .plugins
                .iter()
                .enumerate()
                .skip(form.page * PAGE)
                .take(PAGE)
            {
                ui.add_space(8.0);
                ui.push_id(i, |ui| {
                    card(ui, p, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let title = if plugin.name.trim().is_empty() {
                            plugin.id.as_str()
                        } else {
                            plugin.name.as_str()
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(title)
                                    .font(ui_font(Weight::SemiBold, 14.0))
                                    .color(p.foreground),
                            )
                            .wrap(),
                        );
                        let subtitle = if plugin.relative_path.trim().is_empty() {
                            plugin.id.clone()
                        } else {
                            format!("{} · {}", plugin.id, plugin.relative_path)
                        };
                        if !subtitle.trim().is_empty() {
                            ui.add(egui::Label::new(muted(p, subtitle)).wrap());
                        }
                        if !plugin.adapter.trim().is_empty() || plugin.has_server || plugin.has_client {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(5.0);
                                if !plugin.adapter.trim().is_empty() {
                                    badge(ui, p, Tone::Neutral, &plugin.adapter);
                                }
                                if plugin.has_server {
                                    badge(ui, p, Tone::Info, "Server");
                                }
                                if plugin.has_client {
                                    badge(ui, p, Tone::Info, "Client");
                                }
                            });
                        }
                        let mut declared = false;
                        for (label, data) in [
                            ("Permissions", &plugin.permissions),
                            ("Capabilities", &plugin.capabilities),
                        ] {
                            if has_entries(data) {
                                declared = true;
                                ui.add(
                                    egui::Label::new(muted(
                                        p,
                                        format!("{label} · {}", format_entries(data)),
                                    ))
                                    .wrap(),
                                );
                            }
                        }
                        if !declared {
                            ui.label(muted(p, "No permissions declared."));
                        }
                        if plugin.installed || view.plugins.iter().any(|item| item.id == plugin.id)
                        {
                            badge(ui, p, Tone::Success, "Installed");
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                                for (label, link) in [("Install", false), ("Link", true)] {
                                    if (!link || preview.local)
                                        && TextButton::new(ButtonKind::Secondary, label)
                                            .enabled(!busy)
                                            .show(ui, p)
                                            .clicked()
                                    {
                                        form.confirm = Some((i, link));
                                    }
                                }
                            });
                        }
                    })
                });
            }
            if let Some((i, link)) = form.confirm
                && let Some(plugin) = preview.plugins.get(i)
            {
                let verb = if link { "Link" } else { "Install" };
                let target = if plugin.id.trim().is_empty() {
                    plugin.name.as_str()
                } else {
                    plugin.id.as_str()
                };
                let choice = confirm_dialog(
                    ui.ctx(),
                    p,
                    "repo_install",
                    ui_row(430.0),
                    &format!("{verb} and enable {target}?"),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(form.source.trim())
                                    .font(ui_mono(12.0))
                                    .color(p.foreground),
                            )
                            .wrap(),
                        );
                        if !plugin.relative_path.trim().is_empty() {
                            ui.add(egui::Label::new(muted(p, &plugin.relative_path)).wrap());
                        }
                        ui.add_space(10.0);
                        notice(
                            ui,
                            p,
                            Icon::TriangleAlert,
                            Tone::Warning,
                            "Only install trusted code. This turns on daemon plugins if needed. Plugins run with the daemon’s permissions.",
                        );
                        if link {
                            ui.add_space(8.0);
                            ui.add(
                                egui::Label::new(muted(
                                    p,
                                    "Changes in this folder can run on the next reload.",
                                ))
                                .wrap(),
                            );
                        }
                    },
                    TextButton::new(
                        ButtonKind::Primary,
                        if link {
                            "Confirm link"
                        } else {
                            "Confirm install"
                        },
                    ),
                );
                if let Some(yes) = choice {
                    form.confirm = None;
                    if yes && !busy {
                        let src = form.source.trim().to_owned();
                        let host = host.to_owned();
                        let id = plugin.id.clone();
                        let fingerprint = plugin.fingerprint.clone();
                        form.start(ui, WorkerKind::Stage(link), move || {
                            #[derive(Deserialize)]
                            struct Staged {
                                path: String,
                                #[serde(rename = "enablePlugins")]
                                enable_plugins: bool,
                            }
                            let mut args = vec![
                                "add",
                                "--stage-only",
                                "--plugin",
                                &id,
                                "--expect",
                                &fingerprint,
                            ];
                            if link {
                                args.push("--link");
                            }
                            args.extend(["--", &src]);
                            run::<Staged>(&host, &args)
                                .map(|s| Outcome::Staged(s.path, s.enable_plugins))
                        });
                    }
                }
            }
        }
    }
    ui.add_space(12.0);
    ui.data_mut(|d| d.insert_temp(key, form));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_discards_preview_confirmation_and_late_results() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut form = Form {
            worker: Some(rx),
            preview: Some(Arc::new(Preview {
                local: true,
                plugins: vec![Plugin::default()],
            })),
            confirm: Some((0, true)),
            ..Default::default()
        };
        form.invalidate();
        assert!(tx.send(Ok(Outcome::Staged("old".into(), false))).is_err());
        assert!(form.take_result().is_none() && form.preview.is_none() && form.confirm.is_none());
    }
    #[test]
    fn failed_install_keeps_input_and_a_success_is_dispatched_once() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut form = Form {
            worker: Some(rx.clone()),
            source: "./gust".into(),
            ..Default::default()
        };
        tx.send(Err("read only".into())).unwrap();
        assert!(form.take_result().is_none());
        assert_eq!(form.source, "./gust");
        assert_eq!(form.error.as_deref(), Some("read only"));
        form.worker = Some(rx);
        tx.send(Ok(Outcome::Staged("/plugins/gust".into(), false)))
            .unwrap();
        assert!(
            matches!(form.take_result(),Some(PluginAction::Install(path)) if path=="/plugins/gust")
        );
        assert!(form.take_result().is_none());
    }

    #[test]
    fn declared_permissions_format_cleanly_without_raw_json_brackets() {
        assert_eq!(
            format_entries(&serde_json::json!(["fs:read", "net"])),
            "fs:read, net"
        );
        assert_eq!(
            format_entries(&serde_json::json!({"fs": true, "network": "local"})),
            "fs, network: local"
        );
        assert_eq!(format_entries(&serde_json::json!(" read ")), "read");
    }
}
