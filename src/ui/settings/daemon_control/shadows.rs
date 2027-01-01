//! Local launcher settings. The CLI validates directories and performs all file I/O.
use super::*;
use crate::ui::settings::field_label;
use crate::ui::widgets::toggle_switch;
use serde::{Deserialize, Serialize};

pub(super) const KEY: &str = "directory-shadows";

fn enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rule {
    target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
}

#[derive(Default)]
pub(super) struct Editor {
    original: String,
    rules: Vec<Rule>,
    index: usize,
    pub(super) dirty: bool,
    pub(super) confirm_remove: bool,
}

impl Editor {
    fn load(&mut self, value: &str) -> serde_json::Result<()> {
        self.rules = serde_json::from_str(value)?;
        self.index = self.index.min(self.rules.len().saturating_sub(1));
        self.original = value.to_owned();
        self.dirty = false;
        self.confirm_remove = false;
        Ok(())
    }

    fn add(&mut self, target: &str) {
        self.index = self.rules.len();
        self.rules.push(Rule {
            target: target.into(),
            source: None,
            read_only: true,
            enabled: true,
            workspace_id: None,
        });
        self.dirty = true;
    }

    fn remove(&mut self) {
        self.rules.remove(self.index);
        self.index = self.index.saturating_sub(1);
        self.dirty = true;
    }

    fn select_rule(&mut self, ui: &mut Ui, p: &Palette) {
        let label = |i: usize, rule: &Rule| {
            let name = if rule.target.is_empty() {
                "New directory"
            } else {
                &rule.target
            };
            let status = if rule.enabled { "" } else { " (off)" };
            format!("{}. {name}{status}", i + 1)
        };
        let style = SelectStyle {
            width: Some(ui.available_width()),
            tooltip: "Directory shadow",
            ..Default::default()
        };
        select(
            ui,
            p,
            "shadow_rule",
            &label(self.index, &self.rules[self.index]),
            style,
            |ui| {
                for (i, rule) in self.rules.iter().enumerate() {
                    let row = MenuRow {
                        label: &label(i, rule),
                        detail: rule.workspace_id.as_deref().unwrap_or("All workspaces"),
                        selected: self.index == i,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        self.index = i;
                    }
                }
            },
        );
    }
}

fn path_field(ui: &mut Ui, p: &Palette, title: &str, value: &mut String, hint: &str) -> bool {
    field_label(ui, p, title);
    text_field(
        ui,
        p,
        title,
        value,
        hint,
        ui.available_width(),
        FieldStyle {
            mono: true,
            ..Default::default()
        },
    )
    .changed()
}

fn edit(ui: &mut Ui, p: &Palette, rule: &mut Rule, workspace: Option<&(String, String)>) -> bool {
    let mut changed = path_field(ui, p, "Directory to hide", &mut rule.target, "~/.agents/skills");
    ui.horizontal_wrapped(|ui| {
        if let Some(bind) = segmented_control(ui, p, &[(false, "Empty"), (true, "Bind")], rule.source.is_some()) {
            rule.source = bind.then(String::new);
            changed = true;
        }
        for (label, flag) in [("Read-only", &mut rule.read_only), ("Enabled", &mut rule.enabled)] {
            changed |= toggle_switch(ui, p, flag, label);
            ui.label(muted(p, label));
        }
    });
    if let Some(source) = &mut rule.source {
        changed |= path_field(ui, p, "Host directory to show instead", source, "~/isolated-skills");
        if !rule.read_only {
            ui.label(muted(p, "Writes change files in the host directory."));
        }
    }
    field_label(ui, p, "Scope");
    if let Some(scoped) = segmented_control(
        ui,
        p,
        &[(false, "Daemon"), (true, "Workspace")],
        rule.workspace_id.is_some(),
    ) {
        rule.workspace_id = scoped.then(|| workspace.map(|(id, _)| id.clone()).unwrap_or_default());
        changed = true;
    }
    if let Some(id) = &mut rule.workspace_id {
        if let Some((current, name)) = workspace {
            if id == current {
                ui.label(muted(p, name));
            } else if TextButton::new(ButtonKind::Secondary, "Use selected workspace")
                .show(ui, p)
                .clicked()
            {
                id.clone_from(current);
                changed = true;
            }
        }
        changed |= path_field(ui, p, "Workspace ID", id, "wks_…");
        ui.label(muted(p, "Requires a Hexu server with workspace shadow support. Overrides the same daemon target for new launches in this workspace."));
    }
    changed
}

pub(super) fn show(ui: &mut Ui, p: &Palette, state: &mut DaemonControlState, setting: &ConfigSetting) {
    field_label(ui, p, "Directory shadows");
    if !cfg!(target_os = "linux") {
        ui.label(muted(p, "Directory shadows require Linux and Bubblewrap (bwrap)."));
        return;
    }
    ui.label(muted(p, "Hide an existing directory behind empty tmpfs or another directory. Use absolute paths or ~/ paths without symlinks. Requires Bubblewrap."));
    let editor = &mut state.shadows;
    if !editor.dirty && editor.original != setting.value && editor.load(&setting.value).is_err() {
        notice(
            ui,
            p,
            Icon::CircleAlert,
            Tone::Danger,
            "Cannot read these directory shadows. Check the launcher version.",
        );
        return;
    }
    let mut save = false;
    let mut discard = false;
    ui.add_enabled_ui(!state.saving_config && !state.loading_config, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (label, target) in [
                ("+ .agents", "~/.agents"),
                ("+ Skills", "~/.agents/skills"),
                ("+ Directory", ""),
            ] {
                if TextButton::new(ButtonKind::Secondary, label)
                    .enabled(editor.rules.len() < 64)
                    .show(ui, p)
                    .clicked()
                {
                    editor.add(target);
                }
            }
        });
        if !editor.rules.is_empty() {
            editor.select_rule(ui, p);
            ui.push_id(("shadow", editor.index), |ui| {
                editor.dirty |= edit(ui, p, &mut editor.rules[editor.index], state.shadow_workspace.as_ref());
            });
        }
        let stale = editor.original != setting.value && !state.saving_config;
        if stale {
            ui.label(muted(
                p,
                "Directory shadows changed outside this editor. Discard to load them.",
            ));
        }
        ui.horizontal_wrapped(|ui| {
            save = TextButton::new(ButtonKind::Primary, "Save shadows")
                .enabled(editor.dirty && !stale)
                .show(ui, p)
                .clicked();
            discard = TextButton::new(ButtonKind::Secondary, "Discard")
                .enabled(editor.dirty)
                .show(ui, p)
                .clicked();
            if !editor.rules.is_empty() && TextButton::new(ButtonKind::GhostDanger, "Remove").show(ui, p).clicked()
            {
                editor.confirm_remove = true;
            }
        });
    });
    if editor.confirm_remove
        && let Some(accepted) = confirm_dialog(
            ui.ctx(),
            p,
            "remove_shadow",
            420.0,
            "Remove this directory shadow?",
            |ui| {
                ui.label(muted(
                    p,
                    "After saving and restarting, the underlying directory may be visible again.",
                ));
            },
            TextButton::new(ButtonKind::Danger, "Remove"),
        )
    {
        editor.confirm_remove = false;
        if accepted {
            editor.remove();
        }
    }
    if discard {
        *editor = Editor::default();
        state.config_errors.remove(KEY);
    } else if save {
        let value = (!editor.rules.is_empty()).then(|| serde_json::to_string(&editor.rules).unwrap());
        state.apply_config(ui.ctx(), KEY.into(), value);
    }
    if let Some(err) = state.config_errors.get(KEY) {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_and_workspace_overrides_round_trip_without_losing_disabled_rules() {
        let mut editor = Editor::default();
        editor.load(r#"[{"target":"~/existing"}]"#).unwrap();
        assert!(editor.rules[0].enabled);
        assert!(!editor.rules[0].read_only);
        editor.add("~/.agents/skills");
        editor.add("~/.agents/skills");
        editor.rules[2].source = Some("~/my skills".into());
        editor.rules[2].workspace_id = Some("wks_a".into());
        editor.rules[2].enabled = false;
        assert_eq!(
            json!(editor.rules[1]),
            json!({"target":"~/.agents/skills","readOnly":true,"enabled":true})
        );
        assert_eq!(
            json!(editor.rules[2]),
            json!({"target":"~/.agents/skills","source":"~/my skills","readOnly":true,"enabled":false,"workspaceId":"wks_a"})
        );
        let mut loaded = Editor::default();
        loaded.load(&json!(editor.rules).to_string()).unwrap();
        assert_eq!(loaded.rules, editor.rules);
        editor.remove();
        assert_eq!(editor.index, 1);
        assert_eq!(editor.rules.len(), 2);
        assert!(editor.dirty);
        assert!(loaded.load(r#"[{"target":"~/existing","unknown":true}]"#).is_err());
        assert_eq!(loaded.rules.len(), 3);
    }
}
