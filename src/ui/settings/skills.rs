use super::{
    ButtonKind, Icon, Palette, RichText, SettingsSection, TextButton, Tone, Ui, card, muted, notice, row_rule,
    status_row,
};
use crate::display::plural;
use crate::skills::bundled::Check;
use crate::theme::ui_font;
use crate::ui::widgets::busy_button;
use fastframe_fonts::Weight;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Default)]
struct Job {
    previous: Arc<Check>,
    result: Arc<OnceLock<Arc<Check>>>,
    updating: bool,
}

fn id() -> egui::Id {
    egui::Id::unique("settings/bundled-skills")
}

impl Job {
    fn get(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp::<Self>(id()))
            .unwrap_or_else(|| Self::start(ctx, Arc::default(), false))
    }

    fn start(ctx: &egui::Context, previous: Arc<Check>, updating: bool) -> Self {
        let job = Self {
            previous: previous.clone(),
            updating,
            ..Self::default()
        };
        let result = job.result.clone();
        let waker = ctx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("bundled-skills".into())
            .spawn(move || {
                let check = if updating {
                    previous.update()
                } else {
                    previous.recheck()
                };
                let _ = result.set(Arc::new(check));
                crate::pane::wake_panes(&waker, &[crate::pane::Pane::Conversation]);
            })
        {
            let mut check = Check::default();
            check
                .errors
                .push(format!("Could not check skills: {error}"));
            let _ = job.result.set(Arc::new(check));
        }
        ctx.data_mut(|data| data.insert_temp(id(), job.clone()));
        job
    }

    fn check(&self) -> &Arc<Check> {
        self.result.get().unwrap_or(&self.previous)
    }
}

/// Whether an installed skill is outdated or could not be checked.
pub(super) fn warning(ctx: &egui::Context) -> bool {
    let job = Job::get(ctx);
    !job.check().outdated.is_empty() || !job.check().errors.is_empty()
}

pub(super) fn can_update(ctx: &egui::Context) -> bool {
    Job::get(ctx).check().can_update()
}

/// Checks the installed skills again. Does nothing before the first check or during an update,
/// which ends with a check of its own.
pub fn refresh(ctx: &egui::Context) {
    let Some(job) = ctx.data(|data| data.get_temp::<Job>(id())) else {
        return;
    };
    if !job.updating || job.result.get().is_some() {
        Job::start(ctx, job.check().clone(), false);
    }
}

/// The state of the installed skills with their update.
pub(super) fn show(ui: &mut Ui, p: &Palette) {
    let job = Job::get(ui.ctx());
    let check = job.check();
    let busy = job.result.get().is_none();
    let count = check.outdated_count();
    let (title, detail, color) = if busy && job.updating {
        ("Updating skills".to_owned(), "A backup of each skill stays beside it.".to_owned(), p.dot_idle)
    } else if busy {
        ("Checking skills".to_owned(), "Compares the copies on this computer with this release.".to_owned(), p.dot_idle)
    } else if count > 0 {
        let detail = if check.can_update() {
            "An update replaces the bundled files, including your edits. A backup stays beside each skill."
        } else {
            "Their files differ from this release."
        };
        let verb = if count == 1 { "is" } else { "are" };
        (format!("{} {verb} outdated", plural(count, "skill")), detail.to_owned(), p.dot_warning)
    } else if !check.errors.is_empty() {
        ("Some skills could not be checked".to_owned(), "Correct the problem and check again.".to_owned(), p.dot_danger)
    } else if check.updated > 0 {
        ("Skills updated".to_owned(), "Reload your agent’s skills.".to_owned(), p.dot_success)
    } else if check.installed == 0 {
        ("No skills installed".to_owned(), "Choose below where to install them.".to_owned(), p.dot_idle)
    } else {
        let copies = plural(check.installed, "installed copy");
        ("All skills are up to date".to_owned(), format!("Checked {copies} on this computer."), p.dot_success)
    };
    card(ui, p, |ui| {
        status_row(ui, p, (&title, &detail, color), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if check.can_update() {
                let update = busy_button(TextButton::new(ButtonKind::Primary, "Update"), busy && job.updating)
                    .enabled(!busy);
                if update.show(ui, p).clicked() && !busy {
                    Job::start(ui.ctx(), check.clone(), true);
                }
            }
            let again = TextButton::new(ButtonKind::Secondary, "Check again").icon(Icon::RefreshCw);
            if busy_button(again, busy && !job.updating).enabled(!busy).show(ui, p).clicked() && !busy {
                refresh(ui.ctx());
            }
        });
        for (at, folder) in check.outdated.iter().enumerate() {
            if at == 0 {
                row_rule(ui, p);
            } else {
                ui.add_space(8.0);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(&folder.folder)
                        .font(ui_font(Weight::Medium, 13.0))
                        .color(p.foreground),
                )
                .wrap(),
            );
            ui.add_space(2.0);
            ui.add(egui::Label::new(muted(p, folder.skills.join(", "))).wrap());
        }
        for error in &check.errors {
            ui.add_space(12.0);
            notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        }
    });
}

/// The same findings as issues of the Doctor page.
pub(super) fn issues(ui: &mut Ui, p: &Palette, active: &mut SettingsSection) {
    let job = Job::get(ui.ctx());
    let check = job.check();
    if !check.outdated.is_empty() {
        let mut text = "Outdated skills".to_owned();
        for folder in &check.outdated {
            text.push_str(&format!("\n{}: {}", folder.folder, folder.skills.join(", ")));
        }
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &text);
        ui.add_space(8.0);
    }
    for error in &check.errors {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        ui.add_space(8.0);
    }
    if TextButton::new(ButtonKind::Secondary, "Open Skills").show(ui, p).clicked() {
        super::go_to(active, SettingsSection::Skills);
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::settings::{self, SettingsAction, doctor};
    use egui::{Event, Pos2};
    use std::fs;

    #[test]
    fn busy_and_failed_skill_updates_show_feedback() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let job = Job {
            updating: true,
            ..Job::default()
        };
        ctx.data_mut(|data| data.insert_temp(id(), job.clone()));
        let render = || {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| show(ui, &p));
            let mut text = String::new();
            for shape in &out.shapes {
                if let egui::Shape::Text(label) = &shape.shape {
                    text.push_str(label.galley.text());
                }
            }
            out.drop_without_applying_deltas();
            text
        };
        assert!(render().contains("Updating skills"));
        let mut failed = Check::default();
        failed.errors.push("Could not update paseo".into());
        assert!(job.result.set(Arc::new(failed)).is_ok());
        let text = render();
        assert!(
            text.contains("Could not update paseo") && text.contains("Check again"),
            "{text}"
        );
    }

    #[test]
    fn doctor_and_skills_share_warnings_and_one_click_clears_both() {
        let home = std::env::temp_dir().join(format!("hexu-ui-doctor-skills-{}", std::process::id()));
        let bundle = home.join("bundle");
        for name in ["paseo", "hexu"] {
            for (root, text) in [(&bundle, "current"), (&home.join(".cursor/skills"), "old")] {
                let dir = root.join(name);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("SKILL.md"), text).unwrap();
            }
        }
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let job = Job::default();
        assert!(
            job.result
                .set(Arc::new(Check::scan(&home, &bundle)))
                .is_ok()
        );
        ctx.data_mut(|data| data.insert_temp(id(), job));
        doctor::healthy(&ctx);
        let render = |section: &mut SettingsSection, events: Vec<Event>| {
            let mut badge = false;
            let out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    badge = doctor::warning(ui, &[]);
                    match section {
                        SettingsSection::Doctor => doctor::show(
                            ui,
                            &mut crate::config::AppConfig::default(),
                            &p,
                            section,
                            &mut SettingsAction::default(),
                        ),
                        SettingsSection::Skills => settings::show_skills_section(
                            ui,
                            &p,
                            settings::ConnectionTone::Offline,
                            None,
                            &mut SettingsAction::default(),
                        ),
                        _ => unreachable!(),
                    }
                },
            );
            let mut text = String::new();
            let mut button = None;
            for shape in &out.shapes {
                if let egui::Shape::Text(label) = &shape.shape {
                    text.push_str(label.galley.text());
                    if matches!(
                        label.galley.text(),
                        "Open Skills" | "Update"
                    ) {
                        button = Some(label.visual_bounding_rect().center());
                    }
                }
            }
            out.drop_without_applying_deltas();
            (text, button, badge)
        };
        let click = |section: &mut SettingsSection, pos: Pos2| {
            for pressed in [true, false] {
                render(
                    section,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        let mut section = SettingsSection::Doctor;
        for expected in ["Outdated skills", "2 skills are outdated"] {
            let (text, button, badge) = render(&mut section, vec![]);
            assert!(
                badge && text.contains(expected),
                "{text}"
            );
            assert!(
                text.contains("paseo") && text.contains("hexu") && text.contains("~/.cursor/skills")
            );
            click(&mut section, button.unwrap());
        }
        let job = ctx.data(|data| data.get_temp::<Job>(id())).unwrap();
        assert!(job.updating);
        let result = job.result.wait();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.updated, 2);
        for mut section in [SettingsSection::Skills, SettingsSection::Doctor] {
            let (text, button, badge) = render(&mut section, vec![]);
            assert!(
                !badge && button.is_none() && !text.to_lowercase().contains("outdated"),
                "{text}"
            );
        }
        fs::remove_dir_all(home).unwrap();
    }
}
