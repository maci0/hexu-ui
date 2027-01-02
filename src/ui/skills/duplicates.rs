//! Browse duplicate names and review exactly which folders can share files.
use super::*;
use crate::skills::{Consolidation, Inventory, Library};
use crate::ui::widgets::{copy_button, paint_path};

pub(super) fn show(ui: &mut Ui, p: &Palette, library: &mut Library) {
    let busy = library.busy();
    let ready = library.inventory.consolidations_ready;
    let wide = ui.available_width() >= ui_row(650.0);
    let search = |ui: &mut Ui, library: &mut Library| {
        if search_field(
            ui,
            p,
            "duplicate_search",
            &mut library.duplicate_query,
            "Search duplicates, sources, paths",
            ui.available_width(),
        )
        .changed()
        {
            library.filter_duplicates();
        }
    };
    let link_all = |ui: &mut Ui, library: &mut Library| {
        let n = library.matching_copies;
        let label = if n == 0 {
            "Symlink all".into()
        } else {
            format!("Symlink all ({n})")
        };
        let button = TextButton::new(ButtonKind::Primary, &label).icon(Icon::Link);
        let resp = ui
            .add_enabled_ui(ready && !busy && n > 0, |ui| button.show(ui, p))
            .inner;
        if tooltip(
            resp,
            p,
            "Review identical copies in the current results",
            None,
        )
        .clicked()
        {
            library.pending = Some(Action::ConsolidateAll(library.matching_links()));
        }
    };
    if wide {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT)),
            Layout::right_to_left(Align::Center),
            |ui| {
                link_all(ui, library);
                ui.add_space(6.0);
                search(ui, library);
            },
        );
    } else {
        search(ui, library);
        ui.add_space(6.0);
        link_all(ui, library);
    }
    ui.add_space(10.0);
    let groups = &library.duplicate_groups;
    let inventory = &library.inventory;
    if groups.is_empty() {
        let clear = (!library.duplicate_query.trim().is_empty())
            .then(|| TextButton::new(ButtonKind::Secondary, "Clear search"));
        if empty_state(
            ui,
            p,
            Icon::Search,
            "No matching duplicates",
            "Try another name or path.",
            clear,
        ) {
            library.duplicate_query.clear();
            library.filter_duplicates();
            ui.ctx().request_repaint();
        }
        return;
    }
    let summary = if !ready {
        "Comparing folders…".to_owned()
    } else if library.matching_copies == 0 {
        "No identical copies to link".to_owned()
    } else {
        format!("{} ready to link", plural(library.matching_copies, "copy"))
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Duplicate skills")
                .font(ui_font(Weight::SemiBold, 15.0))
                .color(p.foreground),
        );
        badge(ui, p, Tone::Neutral, &groups.len().to_string());
        ui.label(muted(p, summary));
    });
    ui.add_space(8.0);

    let id = ui.scope_id().with("selected_duplicate");
    let previous = ui.ctx().data(|data| data.get_temp::<String>(id));
    let mut selected = previous
        .as_ref()
        .and_then(|name| {
            groups
                .binary_search_by(|g| inventory.skills[g.skills.start].name.cmp(name))
                .ok()
        })
        .unwrap_or(0);
    let viewport = (ui.clip_rect().bottom() - ui.cursor().top() - 42.0).max(ui_row(260.0));
    let width = ui.available_width();
    let left = if wide { (width * 0.42).floor() } else { width };
    let layout = if wide {
        Layout::left_to_right(Align::Min)
    } else {
        Layout::top_down(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(12.0);
        let height = if wide { viewport } else { ui_row(160.0) };
        ui.allocate_ui_with_layout(Vec2::new(left, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(left);
            list_card(ui, p, |ui| {
                let h = ui_row(50.0);
                egui::ScrollArea::vertical().id_salt("duplicate_names")
                    .max_height(height).content_margin(egui::Margin::same(4))
                    .auto_shrink([false, true]).show_rows(ui, h, groups.len(), |ui, rows| {
                        for i in rows {
                            let group = &groups[i];
                            let skill = &inventory.skills[group.skills.start];
                            let folders = plural(group.skills.len(), "folder");
                            let (meta, tone) = if !ready {
                                (format!("{folders} · Checking"), Tone::Neutral)
                            } else if group.identical == 0 {
                                (format!("{folders} · Review separately"), Tone::Warning)
                            } else {
                                (format!("{folders} · {} to link", group.identical), Tone::Success)
                            };
                            if browser_row(ui, p, skill, selected == i, h, &meta, tone) {
                                selected = i;
                                ui.ctx().data_mut(|data| data.insert_temp(id, skill.name.clone()));
                            }
                        }
                    });
            });
        });
        let group = &groups[selected];
        let skills = &inventory.skills[group.skills.clone()];
        let right = if wide { width - left - 12.0 } else { width };
        ui.allocate_ui_with_layout(Vec2::new(right, viewport), Layout::top_down(Align::Min), |ui| {
            ui.set_width(right);
            list_card(ui, p, |ui| {
                hygiene_row(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&skills[0].name)
                                .font(ui_font(Weight::SemiBold, 16.0))
                                .color(p.foreground),
                        )
                        .wrap(),
                    );
                    if group.identical > 0 {
                        ui.add(
                            egui::Label::new(muted(
                                p,
                                "Symlinks share files with the folder marked Keep.",
                            ))
                            .wrap(),
                        );
                    } else if ready {
                        ui.add(
                            egui::Label::new(muted(
                                p,
                                "These folders differ or belong to separate scopes. No links will be created.",
                            ))
                            .wrap(),
                        );
                    }
                });
                let height = ui_row(91.0);
                egui::ScrollArea::vertical().id_salt(("copies", &skills[0].name))
                    .max_height(ui.available_height().max(height))
                    .show_rows(ui, height, skills.len(), |ui, rows| {
                        for i in rows {
                            let skill = &skills[i];
                            let keep = group.targets.contains(&skill.directory);
                            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), height), Layout::top_down(Align::Min), |ui| {
                                hairline(ui, p);
                                hygiene_row(ui, |ui| {
                                    ui.push_id(&skill.directory, |ui| {
                                        installation(ui, p, inventory, keep, skill, busy, &mut library.pending);
                                    });
                                });
                            });
                        }
                    });
            });
        });
    });
}

fn folder_name(path: &Path) -> String {
    let folder = path.parent().unwrap_or(path);
    if folder
        .parent()
        .is_some_and(|p| p.ends_with(".claude/skills/synced"))
    {
        let id = folder.file_name().unwrap_or_default().to_string_lossy();
        return format!("Claude sync · {}", &id[..id.floor_char_boundary(8)]);
    }
    let name = folder
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy();
    match name.as_ref() {
        ".agents" => "Shared agents".into(),
        ".claude" => "Claude".into(),
        ".codex" => "Codex".into(),
        "antigravity" => "Antigravity".into(),
        _ => name.trim_start_matches('.').to_owned(),
    }
}

fn installation(
    ui: &mut Ui,
    p: &Palette,
    inv: &Inventory,
    keep: bool,
    skill: &Skill,
    busy: bool,
    pending: &mut Option<Action>,
) {
    let link = inv.copy_for(skill);
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT)),
        Layout::right_to_left(Align::Center),
        |ui| {
            if let Some(copy) = link {
                let button = TextButton::new(ButtonKind::Secondary, "Symlink").icon(Icon::Link);
                if ui
                    .add_enabled_ui(!busy, |ui| button.show(ui, p).clicked())
                    .inner
                {
                    *pending = Some(Action::Consolidate(copy.clone()));
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let name = folder_name(&skill.directory);
                let icon = ui
                    .allocate_exact_size(Vec2::splat(ui_row(15.0)), egui::Sense::hover())
                    .0;
                if let Some(brand) = crate::icons::BrandIcon::for_provider(&name) {
                    crate::ui::widgets::paint_brand_icon(ui, brand, icon.center(), 15.0);
                } else {
                    paint_icon(ui, Icon::Folder, icon.center(), 15.0, p.foreground_muted);
                }
                let max = (ui.available_width() - ui_row(79.0)).max(40.0);
                let font = ui_font(Weight::Medium, 13.0);
                let width = cached_no_wrap_galley(ui.painter(), &name, font.clone(), p.foreground)
                    .size()
                    .x
                    .ceil()
                    .min(max);
                let label = ui.add_sized(
                    Vec2::new(width, ui_row(20.0)),
                    egui::Label::new(RichText::new(&name).font(font).color(p.foreground))
                        .truncate()
                        .halign(Align::Min),
                );
                tooltip(label, p, &name, None);
                if keep {
                    badge(ui, p, Tone::Success, "Keep");
                } else if link.is_some() {
                    badge(ui, p, Tone::Info, "Identical");
                } else if inv.consolidations_ready {
                    badge(ui, p, Tone::Neutral, "Separate");
                }
            });
        },
    );
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            copy_button(
                ui,
                p,
                "Copy folder path",
                &skill.directory.to_string_lossy(),
            );
            path_label(ui, p, &skill.directory, "");
        });
    });
    let mut detail = if let Some(copy) = link {
        format!("Links to {}", folder_name(&copy.target))
    } else if skill.source.is_some() {
        format!("Source · {}", origin(skill))
    } else {
        "Local files · No upstream source recorded".to_owned()
    };
    if !skill.version.is_empty() {
        detail.push_str(&format!(" · v{}", skill.version.trim_start_matches('v')));
    }
    let label = ui.add(egui::Label::new(muted(p, &detail)).truncate());
    tooltip(label, p, &detail, None);
}

fn path_label(ui: &mut Ui, p: &Palette, path: &Path, prefix: &str) {
    let path = format!("{prefix}{}", home_relative(path));
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ui_row(19.0)),
        egui::Sense::hover(),
    );
    let (_, cut) = paint_path(
        ui.painter(),
        rect.left(),
        rect.center().y,
        rect.width(),
        &path,
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    if cut {
        tooltip(resp, p, &path, None);
    }
}

pub(super) fn preview(ui: &mut Ui, p: &Palette, copies: &[Consolidation]) {
    ui.add_space(8.0);
    let height = ui_row(46.0);
    let max_height = (ui.ctx().viewport_rect().height() * 0.35).max(ui_row(92.0));
    egui::ScrollArea::vertical()
        .id_salt("link_preview")
        .max_height(max_height)
        .show_rows(ui, height, copies.len(), |ui, rows| {
            for i in rows {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        path_label(ui, p, &copies[i].path, "Link: ");
                        path_label(ui, p, &copies[i].target, "Keep: ");
                    },
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_button_opens_a_review_of_the_visible_copies() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut library = Library::default();
        let target = PathBuf::from("/example/.agents/skills/demo");
        let path = PathBuf::from("/example/.codex/skills/demo");
        for directory in [target.clone(), path.clone()] {
            library.inventory.skills.push(Skill {
                name: "demo".into(),
                description: String::new(),
                version: String::new(),
                file: directory.join("SKILL.md"),
                directory,
                instruction_tokens: None,
                locations: vec![],
                source: None,
                status: Status::Local,
                update: None,
            });
        }
        library.inventory.consolidations.push(Consolidation {
            path: path.clone(),
            target,
        });
        library.inventory.consolidations_ready = true;
        library.filter_duplicates();
        let frame = |library: &mut Library, events| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(840.0, 550.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show(ui, &state.palette, library));
            out.textures_delta.clear();
            out
        };
        let out = frame(&mut library, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Symlink all (1)" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("bulk button");
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut library,
            vec![egui::Event::PointerMoved(pos), click(true)],
        );
        frame(&mut library, vec![click(false)]);
        let Some(Action::ConsolidateAll(links)) = library.pending else {
            panic!("expected preview")
        };
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].path, path);
    }
}
