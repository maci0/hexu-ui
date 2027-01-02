mod duplicates;
mod usage;

use crate::browser::{open_external_file, open_link};
use crate::display::{home_relative, plural};
use crate::icons::Icon;
use crate::skills::{Action, CLI_VERSION, Filter, Skill, Status};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::timeline_tasks::format_tokens;
use crate::ui::plugins::{PAGE_WIDTH, list_card};
use crate::ui::settings::setting_row;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, cached_no_wrap_galley, confirm_dialog, empty_state,
    first_baseline, fold_icon, hairline, muted, notice, page, page_header, paint_hairline, paint_hover, paint_icon,
    paint_selection, paint_truncated_text, search_field, segmented_control, selected_fill, tooltip,
};
#[cfg(test)]
use egui::Color32;
use egui::{Align, Layout, Rect, RichText, Stroke, TextWrapMode, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn show(ui: &mut Ui, state: &mut AppState) {
    state.sync_skills(ui.ctx());
    let library = &mut state.skills;
    library.load_usage();
    let p = state.palette;
    let mut error = None;
    let mut open_session = None;
    let now = state.frame_now_secs;
    let agents = &state.agents;
    page(ui, "skills_library", PAGE_WIDTH, |ui| {
        let busy = library.busy();
        let total = library.inventory.unique_name_count;
        let updates = library.inventory.update_count();
        let unavailable = library.inventory.unavailable_count;
        let subtitle = if library.applying {
            "Applying skill changes"
        } else if busy && library.checking {
            "Checking sources for updates"
        } else if busy {
            "Scanning skill folders"
        } else {
            match library.filter {
                Filter::Hygiene => "Compare installations and link identical copies.",
                Filter::Updates => "Check tracked installations against their sources.",
                Filter::Usage => "See which skills your agents use.",
                Filter::All => "Browse installed skills, their sources and where they’re used.",
            }
        };
        page_header(ui, &p, "Skills", subtitle, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                let check =
                    TextButton::new(ButtonKind::Primary, "Check for updates").icon(Icon::RefreshCw);
                let check = if busy && library.checking && !library.applying {
                    check.busy()
                } else {
                    check
                };
                if check.show(ui, &p).clicked() {
                    library.filter = Filter::Updates;
                    library.query.clear();
                    library.refresh(ui.ctx(), true);
                }
                if IconButton::new(Icon::FolderOpen, "Rescan skill folders")
                    .show(ui, &p)
                    .clicked()
                {
                    library.refresh(ui.ctx(), false);
                }
            });
        });

        let issues = library.inventory.broken_links.len()
            + library.inventory.unmatched.len()
            + library.inventory.duplicates.len();
        library.filter = overview(ui, &p, library.filter, total, updates, issues);
        ui.add_space(16.0);

        if let Some(message) = &library.inventory.notice {
            notice(ui, &p, Icon::Info, Tone::Neutral, message);
            ui.add_space(8.0);
        }
        for warning in &library.inventory.warnings {
            notice(ui, &p, Icon::TriangleAlert, Tone::Warning, warning);
            ui.add_space(8.0);
        }
        if library.filter == Filter::Usage {
            open_session = usage::show(ui, &p, library, now, agents, &mut error);
            return;
        }
        if library.filter == Filter::Hygiene {
            library.ensure_consolidations(ui.ctx());
            show_hygiene(ui, &p, library, &mut error);
            return;
        }
        if library.filter == Filter::Updates {
            let current = library.inventory.current_count;
            let tracked = library.inventory.tracked_count;
            let manual = library.inventory.skills.len() - tracked;
            let other = tracked.saturating_sub(updates + current + unavailable);
            ui.horizontal_wrapped(|ui| {
                badge(ui, &p, Tone::Info, &format!("{updates} available"));
                badge(ui, &p, Tone::Success, &format!("{current} up to date"));
                if unavailable > 0 {
                    badge(ui, &p, Tone::Warning, &format!("{unavailable} unverified"));
                }
                if other > 0 {
                    ui.label(muted(&p, format!("{other} unchecked")));
                }
                if manual > 0 {
                    ui.label(muted(&p, format!("{manual} managed elsewhere or local")));
                }
            });
            ui.add_space(10.0);
        }
        let width = ui.available_width();
        let inline = width >= ui_row(480.0);
        let search = |ui: &mut Ui, query: &mut String| {
            let hint = "Search skills, sources, paths";
            search_field(ui, &p, "skills_search", query, hint, ui.available_width());
        };
        let orders = [(false, "Name"), (true, "Last used")];
        let mut order = None;
        if inline {
            let row = Vec2::new(width, ui_row(CONTROL_HEIGHT));
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                order = segmented_control(ui, &p, &orders, library.recent_first);
                search(ui, &mut library.query);
            });
        } else {
            search(ui, &mut library.query);
            ui.add_space(8.0);
            order = segmented_control(ui, &p, &orders, library.recent_first);
        }
        library.recent_first = order.unwrap_or(library.recent_first);
        ui.add_space(12.0);
        let query = library.query_lower().to_owned();
        let inventory = &library.inventory;
        let mut shown: Vec<&Skill> = Vec::with_capacity(inventory.skills.len());
        for (index, skill) in inventory.skills.iter().enumerate() {
            if (library.filter != Filter::Updates || skill.update.is_some())
                && (query.is_empty() || library.search_haystack(index).contains(&query))
            {
                shown.push(skill);
            }
        }
        if shown.len() > 1 {
            if library.recent_first {
                shown.sort_by_cached_key(|skill| {
                    std::cmp::Reverse(library.usage_timestamp(&skill.file))
                });
            }
            if library.filter == Filter::Updates {
                shown.sort_by_key(|skill| match skill.status {
                    Status::Update => 0,
                    Status::Unavailable => 1,
                    Status::Current => 3,
                    _ => 2,
                });
            }
        }
        let mut groups: Vec<Vec<&Skill>> = Vec::with_capacity(shown.len());
        let mut by_name = if library.filter == Filter::All {
            HashMap::with_capacity(shown.len())
        } else {
            HashMap::new()
        };
        for skill in shown {
            if library.filter == Filter::All {
                let index = *by_name.entry(&skill.name).or_insert(groups.len());
                if let Some(group) = groups.get_mut(index) {
                    group.push(skill);
                    // Lead with a managed installation even when a local copy sorts first.
                    if skill.update.is_some() && group[0].update.is_none() {
                        let last = group.len() - 1;
                        group.swap(0, last);
                    }
                    continue;
                }
            }
            groups.push(vec![skill]);
        }
        if groups.is_empty() {
            let (title, detail) = if busy {
                (
                    "Loading skills",
                    "The list will refresh when the scan finishes.",
                )
            } else if library.filter == Filter::Updates && query.is_empty() {
                ("No tracked installations", "Only skills with a matching skills CLI lock record can update here. See Provenance in the library.")
            } else if total == 0 {
                (
                    "No installed skills found",
                    "Rescan after adding skills to an agent folder.",
                )
            } else {
                (
                    "No matching skills",
                    "Try a different name, source, or path.",
                )
            };
            let updates = library.filter == Filter::Updates && updates == 0 && !busy;
            let icon = if updates { Icon::CircleArrowUp } else { Icon::Blocks };
            let clear = (!query.is_empty())
                .then(|| TextButton::new(ButtonKind::Secondary, "Clear search"));
            if empty_state(ui, &p, icon, title, detail, clear) {
                library.query.clear();
                ui.ctx().request_repaint();
            }
        } else {
            let view = if library.filter == Filter::Updates {
                "updates"
            } else {
                "library"
            };
            let selected = show_browser(ui, &p, view, &groups, &library.usage, busy, &mut error);
            if let Some(update) = selected.and_then(|skill| skill.update.clone()) {
                library.pending = Some(Action::Update(update));
            }
        }
    });
    if let Some(action) = library.pending.as_ref() {
        let (title, detail, button) = match action {
            Action::Update(update) => (
                "Update skill?", format!(
                    "Update {} from {} in {} scope? The skills manager may replace local edits. If the CLI is missing, this runs skills {CLI_VERSION} via npm.",
                    update.name, update.source(), update.scope(),
                ), "Update",
            ),
            Action::Consolidate(copy) => (
                "Replace copy with symlink?", format!(
                    "Replace {} with a directory symlink to {}? Edits through either path will affect the same files.",
                    home_relative(&copy.path), home_relative(&copy.target),
                ), "Create symlink",
            ),
            Action::ConsolidateAll(copies) => (
                "Symlink identical copies?",
                format!("Replace {} with links to the folders shown below. Edits will be shared. Each copy is checked again before linking. Changed folders are skipped.", plural(copies.len(), "folder")),
                "Symlink all",
            ),
            Action::Unlink(link) => (
                "Remove broken link?", format!("Remove the link at {}?", home_relative(&link.path)), "Remove link",
            ),
        };
        let kind = if matches!(action, Action::Unlink(_)) { ButtonKind::Danger } else { ButtonKind::Primary };
        let text = |ui: &mut Ui| {
            ui.add(egui::Label::new(muted(&p, detail)).wrap());
            if let Action::ConsolidateAll(copies) = action {
                duplicates::preview(ui, &p, copies);
            }
        };
        let width = if matches!(action, Action::ConsolidateAll(_)) { 600.0 } else { 420.0 };
        let answer = confirm_dialog(ui.ctx(), &p, "skills_confirm", width, title, text, TextButton::new(kind, button));
        if let Some(confirmed) = answer
            && let Some(action) = library.pending.take()
            && confirmed
        {
            library.apply(ui.ctx(), action);
        }
    }
    if let Some(error) = error {
        state.show_toast(Toast::failed(error));
    }
    if let Some(agent) = open_session {
        state.select_agent(agent);
    }
}

fn overview(
    ui: &mut Ui,
    p: &Palette,
    current: Filter,
    total: usize,
    updates: usize,
    issues: usize,
) -> Filter {
    let width = ui.available_width();
    if width < ui_row(650.0) {
        let library = format!("Library {total}");
        let updates = format!("Updates {updates}");
        let hygiene = format!("Hygiene {issues}");
        return segmented_control(
            ui,
            p,
            &[
                (Filter::All, &library),
                (Filter::Updates, &updates),
                (Filter::Hygiene, &hygiene),
                (Filter::Usage, "Usage"),
            ],
            current,
        )
        .unwrap_or(current);
    }
    let mut next = current;
    ui.horizontal(|ui| {
        let gap = 12.0;
        ui.spacing_mut().item_spacing.x = gap;
        let card_width = ((width - 3.0 * gap) / 4.0).floor();
        let last_width = width - 3.0 * (card_width + gap);
        for (filter, icon, label, count, tone) in [
            (Filter::All, Icon::Blocks, "Library", Some(total), Tone::Accent),
            (
                Filter::Updates,
                Icon::CircleArrowUp,
                "Updates",
                Some(updates),
                Tone::Info,
            ),
            (
                Filter::Hygiene,
                Icon::Wrench,
                "Hygiene",
                Some(issues),
                Tone::Warning,
            ),
            (Filter::Usage, Icon::ChartColumn, "Usage", None, Tone::Accent),
        ] {
            let active = current == filter;
            let card_width = if filter == Filter::Usage { last_width } else { card_width };
            let size = Vec2::new(card_width, ui_row(56.0));
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            crate::render_cache::record_widget(&response);
            let name = count.map_or_else(|| label.to_owned(), |count| format!("{label}, {count}"));
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, &name)
            });
            let radius_px = if p.win2k || p.macos9 || p.nextstep {
                0
            } else if p.winxp {
                4
            } else {
                8
            };
            let radius = egui::CornerRadius::same(radius_px);
            let edge = if response.has_focus() {
                p.border_focus
            } else if active || response.hovered() {
                p.border_accent
            } else {
                p.border
            };
            let bg = if active { p.surface1.blend(selected_fill(p)) } else { p.surface1 };
            ui.painter().rect_filled(rect, radius, p.surface1);
            if active {
                paint_selection(ui.painter(), p, rect, radius_px, selected_fill(p));
            } else {
                paint_hover(
                    ui,
                    p,
                    response.id,
                    rect,
                    radius,
                    response.hovered() || response.has_focus(),
                );
            }
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            crate::ui::widgets::paint_focus_ring(ui, p, rect, &response);
            let p = &p.in_row_on(active, bg);
            let color = if active || (filter != Filter::All && count.is_some_and(|count| count > 0)) {
                p.status_text(tone.color(p), bg)
            } else {
                p.foreground_muted
            };
            let cy = rect.center().y;
            paint_icon(ui, icon, egui::pos2(rect.left() + 24.0, cy), 18.0, color);
            let left = rect.left() + 44.0;
            let right_pad = rect.right() - 10.0;
            let font = ui_font(Weight::Medium, 13.0);
            let label_galley = cached_no_wrap_galley(ui.painter(), label, font.clone(), p.foreground_muted);
            let (label_x, label_cy) = if let Some(count) = count {
                let fig_font = ui_font(Weight::SemiBold, 20.0);
                let figure = cached_no_wrap_galley(ui.painter(), &count.to_string(), fig_font, p.foreground);
                let top = cy - figure.size().y * 0.5;
                let baseline = top + first_baseline(&figure);
                let after = left + figure.size().x + 7.0;
                ui.painter().galley(egui::pos2(left, top), figure, p.foreground);
                let label_top = baseline - first_baseline(&label_galley);
                (after, label_top + label_galley.size().y * 0.5)
            } else {
                (left, cy)
            };
            let room = (right_pad - label_x).max(0.0);
            if room >= label_galley.size().x {
                ui.painter().galley(
                    egui::pos2(label_x, label_cy - label_galley.size().y * 0.5),
                    label_galley,
                    p.foreground_muted,
                );
            } else {
                paint_truncated_text(
                    ui.painter(),
                    label_x,
                    label_cy,
                    room,
                    label,
                    font,
                    p.foreground_muted,
                );
            }
            if response.clicked() {
                next = filter;
            }
        }
    });
    next
}

fn show_hygiene(
    ui: &mut Ui,
    p: &Palette,
    library: &mut crate::skills::Library,
    error: &mut Option<String>,
) {
    let busy = library.busy();
    let inventory = &library.inventory;
    let pending = &mut library.pending;
    if inventory.broken_links.is_empty()
        && inventory.unmatched.is_empty()
        && inventory.duplicates.is_empty()
    {
        let (icon, title, detail) = if busy {
            (Icon::Blocks, "Scanning skill folders", "")
        } else {
            (
                Icon::ShieldCheck,
                "No hygiene issues found",
                "All skill links, lock records, and folders look clean.",
            )
        };
        empty_state(ui, p, icon, title, detail, None);
        return;
    }
    if !inventory.broken_links.is_empty() {
        hygiene_heading(
            ui,
            p,
            "Broken links",
            inventory.broken_links.len(),
            Tone::Warning,
        );
        list_card(ui, p, |ui| {
            let row_h = ui_row(58.0);
            egui::ScrollArea::vertical()
                .id_salt("hygiene_broken_links")
                .max_height(ui_row(296.0))
                .auto_shrink([false, true])
                .show_rows(ui, row_h, inventory.broken_links.len(), |ui, rows| {
                    for index in rows {
                        let link = &inventory.broken_links[index];
                        let w = ui.available_width();
                        ui.allocate_ui_with_layout(
                            Vec2::new(w, row_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                if index > 0 {
                                    paint_hairline(
                                        ui,
                                        p,
                                        Rect::from_min_size(ui.cursor().min, Vec2::new(w, 1.0)),
                                    );
                                }
                                hygiene_row(ui, |ui| {
                                    let target = format!("Leads to {}, which is gone", link.target.display());
                                    setting_row(ui, p, &home_relative(&link.path), &target, |ui| {
                                        let button = TextButton::new(ButtonKind::Danger, "Remove link");
                                        if ui.add_enabled_ui(!busy, |ui| button.show(ui, p).clicked()).inner {
                                            *pending = Some(Action::Unlink(link.clone()));
                                        }
                                    });
                                });
                            },
                        );
                    }
                });
        });
        ui.add_space(14.0);
    }
    if !inventory.unmatched.is_empty() {
        hygiene_heading(
            ui,
            p,
            "Unmatched lock records",
            inventory.unmatched.len(),
            Tone::Neutral,
        );
        list_card(ui, p, |ui| {
            let row_h = ui_row(58.0);
            egui::ScrollArea::vertical()
                .id_salt("hygiene_unmatched")
                .max_height(ui_row(296.0))
                .auto_shrink([false, true])
                .show_rows(ui, row_h, inventory.unmatched.len(), |ui, rows| {
                    for index in rows {
                        let (name, lock) = &inventory.unmatched[index];
                        let w = ui.available_width();
                        ui.allocate_ui_with_layout(
                            Vec2::new(w, row_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                if index > 0 {
                                    paint_hairline(
                                        ui,
                                        p,
                                        Rect::from_min_size(ui.cursor().min, Vec2::new(w, 1.0)),
                                    );
                                }
                                hygiene_row(ui, |ui| {
                                    setting_row(ui, p, name, &home_relative(lock), |ui| {
                                        if TextButton::new(ButtonKind::Secondary, "Open lockfile").show(ui, p).clicked()
                                            && let Err(reason) = open_external_file(lock)
                                        {
                                            *error = Some(reason);
                                        }
                                    });
                                });
                            },
                        );
                    }
                });
        });
        ui.add_space(14.0);
    }
    if !inventory.duplicates.is_empty() {
        duplicates::show(ui, p, library);
    }
}

fn hygiene_heading(ui: &mut Ui, p: &Palette, title: &str, count: usize, tone: Tone) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, 15.0))
                .color(p.foreground),
        );
        badge(ui, p, tone, &count.to_string());
    });
    ui.add_space(6.0);
}

fn hygiene_row(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(16, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            content(ui);
        });
}

fn show_browser<'a>(
    ui: &mut Ui,
    p: &Palette,
    view: &str,
    skills: &[Vec<&'a Skill>],
    usage: &std::collections::HashMap<PathBuf, String>,
    busy: bool,
    error: &mut Option<String>,
) -> Option<&'a Skill> {
    let selection_id = ui.scope_id().with(("selected_skill", view));
    let previous = ui.ctx().data(|data| data.get_temp::<PathBuf>(selection_id));
    let mut selected_idx = skills
        .iter()
        .position(|group| Some(&group[0].directory) == previous.as_ref())
        .unwrap_or(0);
    let row_height = ui_row(48.0);
    let show_list = |ui: &mut Ui, selected_idx: &mut usize, height: f32, fills: bool| {
        list_card(ui, p, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("skills_browser", view))
                .max_height(height)
                .content_margin(egui::Margin::same(4))
                .auto_shrink([false, !fills])
                .show_rows(ui, row_height, skills.len(), |ui, rows| {
                    for row in rows {
                        let group = &skills[row];
                        let skill = group[0];
                        if skill_list_row(
                            ui,
                            p,
                            skill,
                            *selected_idx == row,
                            row_height,
                        ) {
                            *selected_idx = row;
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(selection_id, skill.directory.clone())
                            });
                        }
                    }
                });
        });
    };
    let show_inspector = |ui: &mut Ui, group: &[&'a Skill], error: &mut Option<String>| -> Option<&'a Skill> {
        let skill = group[0];
        let mut update = None;
        egui::Frame::new()
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 7.0;
                ui.add(
                    egui::Label::new(
                        RichText::new(&skill.name)
                            .font(ui_font(Weight::SemiBold, 16.0))
                            .color(p.foreground),
                    )
                    .wrap(),
                );
                show_metadata(
                    ui,
                    p,
                    skill,
                    usage.get(&skill.file).map(String::as_str),
                );
                ui.add_space(4.0);
                hairline(ui, p);
                ui.add_space(4.0);
                update = show_group_details(ui, p, group, busy, error);
            });
        update
    };
    // Less the borders of the cards and the space that ends a page, so that only the list scrolls.
    let viewport = (ui.clip_rect().bottom() - ui.cursor().top() - 44.0).max(ui_row(250.0));
    if ui.available_width() < ui_row(680.0) {
        show_list(ui, &mut selected_idx, row_height * 5.5, false);
        ui.add_space(12.0);
        let mut update = None;
        list_card(ui, p, |ui| {
            update = show_inspector(ui, &skills[selected_idx], error);
        });
        return update;
    }
    let spacing = 12.0;
    let width = ui.available_width() - spacing;
    let left_width = (width * 0.54).floor();
    let right_width = width - left_width;
    let mut update = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        ui.allocate_ui_with_layout(
            Vec2::new(left_width, viewport),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(left_width);
                show_list(ui, &mut selected_idx, viewport, true);
            },
        );
        let selected = &skills[selected_idx];
        let skill = selected[0];
        ui.allocate_ui_with_layout(
            Vec2::new(right_width, viewport),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(right_width);
                list_card(ui, p, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("skills_inspector", &skill.directory))
                        .max_height(viewport)
                        .show(ui, |ui| {
                            update = show_inspector(ui, selected, error);
                        });
                });
            },
        );
    });
    update
}

fn skill_list_row(ui: &mut Ui, p: &Palette, skill: &Skill, selected: bool, height: f32) -> bool {
    // The same skill can be there once per agent, and then only the folder tells them apart.
    let folder = skill
        .locations
        .first()
        .and_then(|location| location.path.parent());
    let folder = folder.map(home_relative).unwrap_or_default();
    let meta = if skill.source.is_none() && !folder.is_empty() {
        folder
    } else if folder.is_empty() {
        format!("{} · {}", origin(skill), skill.status.label())
    } else {
        format!("{} · {} · {folder}", origin(skill), skill.status.label())
    };
    browser_row(ui, p, skill, selected, height, &meta, status_tone(skill.status))
}

fn browser_row(ui: &mut Ui, p: &Palette, skill: &Skill, selected: bool, height: f32, meta: &str, tone: Tone) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui
        .push_id(&skill.directory, |ui| {
            ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::click())
        })
        .inner;
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            selected,
            &skill.name,
        )
    });
    let radius_px = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        6
    };
    if selected {
        paint_selection(ui.painter(), p, rect, radius_px, selected_fill(p));
    } else {
        let hot = response.hovered() || response.has_focus();
        paint_hover(ui, p, response.id, rect, egui::CornerRadius::same(radius_px), hot);
    }
    crate::ui::widgets::paint_focus_ring(ui, p, rect, &response);
    let row_bg = if selected { p.surface1.blend(selected_fill(p)) } else { p.surface1 };
    let p = &p.in_row_on(selected, row_bg);
    let x = rect.left() + 10.0;
    let offset = ui_row(9.0);
    paint_truncated_text(
        ui.painter(),
        x,
        rect.center().y - offset,
        width - 20.0,
        &skill.name,
        ui_font(Weight::Medium, 13.0),
        p.foreground,
    );
    paint_truncated_text(
        ui.painter(),
        x,
        rect.center().y + offset,
        width - 20.0,
        meta,
        ui_font(Weight::Regular, 12.0),
        p.status_text(tone.color(p), row_bg),
    );
    tooltip(response, p, &skill.name, None).clicked()
}

fn origin(skill: &Skill) -> &str {
    skill
        .source
        .as_ref()
        .map(|source| {
            if source.source.is_empty() {
                source.source_type.as_str()
            } else {
                &source.source
            }
        })
        .filter(|origin| !origin.is_empty())
        .unwrap_or("Local files")
}

fn status_tone(status: Status) -> Tone {
    match status {
        Status::Update => Tone::Info,
        Status::Current => Tone::Success,
        Status::Unavailable => Tone::Warning,
        _ => Tone::Neutral,
    }
}

fn show_metadata(ui: &mut Ui, p: &Palette, skill: &Skill, last_used: Option<&str>) {
    ui.horizontal_wrapped(|ui| {
        badge(ui, p, status_tone(skill.status), skill.status.label());
        if skill.source.is_some() {
            ui.add(egui::Label::new(muted(p, origin(skill))).wrap());
        }
        if !skill.version.is_empty() {
            ui.label(muted(p, &skill.version));
        }
        if let Some(tokens) = skill.instruction_tokens {
            let label = ui.label(muted(p, format!("~{} instruction tokens", format_tokens(tokens))));
            tooltip(label, p, "Estimated from SKILL.md size at about four bytes per token", None);
        }
        if let Some(at) = last_used.and_then(|at| at.parse::<jiff::Timestamp>().ok()) {
            let label = ui.label(muted(p, format!("Used {}", usage::day(at.as_second()))));
            tooltip(label, p, "Based on successful SKILL.md reads in local agent history", None);
        }
    });
}

fn provenance(ui: &mut Ui, p: &Palette, skill: &Skill) {
    ui.label(
        RichText::new("Provenance")
            .font(ui_font(Weight::SemiBold, 12.0))
            .color(p.foreground),
    );
    let Some(source) = skill.source.as_ref() else {
        ui.add(egui::Label::new(muted(p, "Local files · No upstream source recorded")).wrap());
        return;
    };
    let kind = match source.source_type.as_str() {
        "github" => "GitHub",
        "well-known" => "Well-known index",
        "" => "Source",
        kind => kind,
    };
    ui.add(
        egui::Label::new(
            RichText::new(format!("{kind} · {}", origin(skill)))
                .font(ui_font(Weight::Regular, 13.0))
                .color(p.foreground),
        )
        .wrap(),
    );
    if !source.skill_path.is_empty() {
        ui.add(egui::Label::new(muted(p, &source.skill_path)).wrap());
    }
    if !source.source_ref.is_empty() {
        ui.add(egui::Label::new(muted(p, format!("Ref · {}", source.source_ref))).wrap());
    }
    if let Some((label, revision)) = source.revision() {
        let short = revision.strip_prefix("sha256:").unwrap_or(revision);
        ui.horizontal(|ui| {
            let resp = ui.label(muted(p, format!("{label} · {}", &short[..short.floor_char_boundary(12)])));
            tooltip(resp, p, revision, None);
            crate::ui::widgets::copy_button(ui, p, "Copy revision", revision);
        });
    }
    if let Some(update) = &skill.update {
        let lock = if update.scope() == "user" { ".skill-lock.json" } else { "skills-lock.json" };
        ui.add(egui::Label::new(muted(p, format!("{} · {}", update.scope(), lock))).wrap());
    }
    if source.installed_at.is_empty() && source.updated_at.is_empty() { return; }
    ui.horizontal_wrapped(|ui| {
        for (label, date) in [("Installed", &source.installed_at), ("Recorded", &source.updated_at)] {
            if !date.is_empty() {
                ui.label(muted(p, format!("{label} {}", date.get(..10).unwrap_or(date))));
            }
        }
    });
}

fn show_skill_details(
    ui: &mut Ui,
    p: &Palette,
    skill: &Skill,
    busy: bool,
    error: &mut Option<String>,
) -> bool {
    if !skill.description.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new(&skill.description)
                    .font(ui_font(Weight::Regular, 13.0))
                    .color(p.foreground),
            )
            .wrap(),
        );
    }
    ui.add_space(8.0);
    provenance(ui, p, skill);
    match skill.status {
        Status::Unavailable => {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Couldn’t verify this revision. Check source access or retry with the skills CLI below.",
                ))
                .wrap(),
            );
        }
        Status::Unsupported => {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "This lock record needs the skills CLI to check for updates.",
                ))
                .wrap(),
            );
        }
        _ => {}
    }
    ui.add_space(8.0);
    ui.label(
        RichText::new("Installed locations")
            .font(ui_font(Weight::SemiBold, 12.0))
            .color(p.foreground),
    );
    for location in &skill.locations {
        let scope = if location.project {
            "Workspace"
        } else {
            "User"
        };
        let linked = if location.linked {
            " · via symlink"
        } else {
            ""
        };
        ui.add(
            egui::Label::new(muted(
                p,
                format!("{scope} · {}{linked}", home_relative(&location.path)),
            ))
            .wrap(),
        );
    }
    // A folder of its own already says where the file is.
    if skill.locations.iter().all(|location| location.linked) {
        ui.add(
            egui::Label::new(muted(
                p,
                format!("Resolved SKILL.md · {}", home_relative(&skill.file)),
            ))
            .wrap(),
        );
    }
    ui.add_space(4.0);
    let source = skill.source.as_ref().and_then(|source| source.url());
    file_buttons(ui, p, &skill.file, source.as_ref().map(|url| url.as_str()), error);
    if skill.update.is_some() && skill.status != Status::Current {
        let label = if skill.status == Status::Update {
            "Install update"
        } else {
            "Update via CLI"
        };
        return update_button(ui, p, busy, label);
    }
    false
}

fn file_buttons(ui: &mut Ui, p: &Palette, file: &Path, source: Option<&str>, error: &mut Option<String>) {
    ui.horizontal_wrapped(|ui| {
        if TextButton::new(ButtonKind::Secondary, "Open SKILL.md")
            .icon(Icon::FileText)
            .show(ui, p)
            .clicked()
            && let Err(reason) = open_external_file(file)
        {
            *error = Some(reason);
        }
        if let Some(url) = source {
            let resp = TextButton::new(ButtonKind::Ghost, "Open source")
                .icon(Icon::ExternalLink)
                .show(ui, p);
            if resp.clicked() {
                let external = ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
                if let Err(reason) = open_link(ui.ctx(), url, None, external) {
                    *error = Some(reason);
                }
            }
            crate::ui::link_menu::show_link_context_menu(&resp, p, url, None);
        }
        crate::ui::widgets::copy_button(ui, p, "Copy SKILL.md path", &file.to_string_lossy());
    });
}

fn show_group_details<'a>(
    ui: &mut Ui,
    p: &Palette,
    group: &[&'a Skill],
    busy: bool,
    error: &mut Option<String>,
) -> Option<&'a Skill> {
    let skill = group[0];
    let mut update = show_skill_details(ui, p, skill, busy, error).then_some(skill);
    let others = &group[1..];
    if !others.is_empty() {
        egui::CollapsingHeader::new("Other installations")
            .id_salt(&skill.directory)
            .icon(fold_icon(p))
            .show(ui, |ui| {
                for &other in others {
                    egui::CollapsingHeader::new(home_relative(&other.directory))
                        .id_salt(&other.directory)
                        .icon(fold_icon(p))
                        .wrap_mode(TextWrapMode::Truncate)
                        .show(ui, |ui| {
                            show_metadata(ui, p, other, None);
                            if show_skill_details(ui, p, other, busy, error) {
                                update = Some(other);
                            }
                        });
                }
            });
    }
    update
}

#[cfg(test)]
fn show_skill<'a>(
    ui: &mut Ui,
    p: &Palette,
    group: &[&'a Skill],
    last_used: Option<&str>,
    busy: bool,
    error: &mut Option<String>,
) -> Option<&'a Skill> {
    let skill = group[0];
    let mut update = None;
    egui::Frame::new()
        .fill(if skill.status == Status::Update {
            Tone::Info.fill(p).gamma_multiply(0.06)
        } else {
            Color32::TRANSPARENT
        })
        .inner_margin(egui::Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.0;
            let details = egui::CollapsingHeader::new(
                RichText::new(&skill.name)
                    .font(ui_font(Weight::SemiBold, 15.0))
                    .color(p.foreground),
            )
            .id_salt(&skill.directory)
            .icon(fold_icon(p))
            .wrap_mode(TextWrapMode::Truncate)
            .show(ui, |ui| {
                ui.add_space(4.0);
                update = show_group_details(ui, p, group, busy, error);
                ui.add_space(6.0);
            });
            show_metadata(ui, p, skill, last_used);
            if details.body_returned.is_none()
                && skill.status == Status::Update
                && skill.update.is_some()
                && update_button(ui, p, busy, "Install update")
            {
                update = Some(skill);
            }
        });
    update
}

fn update_button(ui: &mut Ui, p: &Palette, busy: bool, label: &str) -> bool {
    ui.add_enabled_ui(!busy, |ui| {
        TextButton::new(ButtonKind::Secondary, label)
            .icon(Icon::ArrowDown)
            .show(ui, p)
            .clicked()
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_skill_name_stays_inside_the_column() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let skill = Skill {
            name: "a-long-skill-name-".repeat(8),
            description: String::new(),
            version: String::new(),
            file: "/skills/long/SKILL.md".into(),
            directory: "/skills/long".into(),
            locations: Vec::new(),
            instruction_tokens: None,
            source: None,
            status: Status::Local,
            update: None,
        };
        let mut taken = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let column = egui::Rect::from_min_size(ui.max_rect().min, Vec2::new(300.0, 400.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                show_skill(ui, &state.palette, &[&skill], None, false, &mut None);
                taken = ui.min_rect();
            });
        });
        out.textures_delta.clear();
        assert!(taken.width() <= 300.0, "{taken:?}");
    }

    #[test]
    fn only_visible_rows_are_laid_out_in_wide_and_narrow_views() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let skills: Vec<Skill> = (0..1_200)
            .map(|i| {
                let dir = PathBuf::from(format!("/skills/skill-{i:04}"));
                Skill {
                    name: format!("skill-{i:04}"),
                    description: String::new(),
                    version: String::new(),
                    file: dir.join("SKILL.md"),
                    directory: dir,
                    locations: Vec::new(),
                    instruction_tokens: None,
                    source: None,
                    status: Status::Local,
                    update: None,
                }
            })
            .collect();
        let groups: Vec<Vec<&Skill>> = skills.iter().map(|skill| vec![skill]).collect();
        let usage = HashMap::new();
        for width in [420.0, 900.0] {
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(width, 600.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                show_browser(
                    ui,
                    &state.palette,
                    "library",
                    &groups,
                    &usage,
                    false,
                    &mut None,
                );
            });
            out.textures_delta.clear();
            let rendered = out
                .shapes
                .iter()
                .filter(|shape| match &shape.shape {
                    egui::Shape::Text(text) => text.galley.text().starts_with("skill-"),
                    _ => false,
                })
                .count();
            assert!((3..30).contains(&rendered), "width={width} rendered {rendered} skill rows");
        }
    }
}

impl AppState {
    pub(crate) fn sync_skills(&mut self, ctx: &egui::Context) {
        let workspace = self
            .sees_processes()
            .then(|| {
                let workspace = self
                    .workspaces
                    .get(self.selected_workspace_id.as_ref()?)?;
                workspace
                    .workspace_directory
                    .as_ref()
                    .or(workspace.project_root_path.as_ref())
                    .map(std::path::PathBuf::from)
            })
            .flatten();
        self.skills.sync(ctx, workspace);
    }
}
