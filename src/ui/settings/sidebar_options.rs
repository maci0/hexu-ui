use super::*;
use crate::config::{SidebarFold, SidebarSection, SidebarStart, ToolCategory};
use crate::ui::sidebar::tools::Tool;

fn startup(ui: &mut Ui, p: &Palette, section: SidebarSection, title: &str, fold: &mut SidebarFold) -> bool {
    let mut changed = false;
    let current = fold.start.label();
    let width = ui_row(118.0).min(ui.available_width().max(64.0));
    let style = SelectStyle { width: Some(width), ..Default::default() };
    let resp = select(ui, p, ("sidebar_start", section), current, style, |ui| {
        for mode in SidebarStart::ALL {
            let row = MenuRow { label: mode.label(), selected: fold.start == mode, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                fold.start = mode;
                changed = true;
            }
        }
    });
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            ui.is_enabled(),
            format!("{title} on startup: {current}"),
        )
    });
    changed
}

pub(super) fn sections(ui: &mut Ui, config: &mut AppConfig, p: &Palette) -> bool {
    use SidebarSection::*;
    let mut changed = false;
    let order = config.sidebar.order;
    let manager_hint = format!("{} dictates to Manager.", crate::ui::manager_dictation::shortcut_label());
    for (index, section) in order.into_iter().enumerate() {
        let (title, hint) = match section {
            Manager => ("Pin Manager chat", manager_hint.as_str()),
            Tasks if !config.timeline_tasks.enabled =>
                ("Tasks card", "Enable timeline enhancements in Timeline & tasks."),
            Tasks => ("Tasks card", "Show task counts by status."),
            Inbox => ("Inbox", "Show agents that need attention."),
            Working => ("Working", "Show running agents."),
            Tools => ("Tools", "Pinned tools stay visible when this is off."),
        };
        let row = ui.push_id(section, |ui| {
            setting_row(ui, p, title, hint, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let toggle = |ui: &mut Ui, visible: &mut bool| toggle_switch(ui, p, visible, title);
                let mut fold = match section {
                    Manager => {
                        changed |= toggle(ui, &mut config.manager_pinned);
                        None
                    }
                    Tasks => {
                        ui.add_enabled_ui(config.timeline_tasks.enabled, |ui| {
                            changed |= toggle(ui, &mut config.timeline_tasks.sidebar_tasks_card);
                        });
                        None
                    }
                    Inbox => Some(&mut config.sidebar.inbox),
                    Working => Some(&mut config.sidebar.working),
                    Tools => Some(&mut config.sidebar.tools),
                };
                if let Some(fold) = &mut fold {
                    changed |= toggle(ui, &mut fold.visible);
                }
                let mut destination = None;
                for (icon, hint, next) in [
                    (Icon::ArrowDown, "Move down", (index + 1 < order.len()).then_some(index + 1)),
                    (Icon::ArrowUp, "Move up", index.checked_sub(1)),
                ] {
                    let hint = format!("{hint} · {title}");
                    let button = IconButton::new(icon, &hint).small();
                    if ui.add_enabled_ui(next.is_some(), |ui| button.show(ui, p)).inner.clicked() {
                        destination = next;
                    }
                }
                if let Some(fold) = fold {
                    ui.add_enabled_ui(fold.visible, |ui| {
                        changed |= startup(ui, p, section, title, fold);
                    });
                }
                if let Some(next) = destination {
                    config.sidebar.order.swap(index, next);
                    changed = true;
                }
            });
        });
        if section == Manager {
            crate::ui::ping::mark(ui, "settings.manager_pinned", row.response.rect);
        }
        if index + 1 < order.len() {
            row_rule(ui, p);
        }
    }
    changed
}

pub(super) fn tools(ui: &mut Ui, config: &mut AppConfig, p: &Palette, tools: &[Tool<'_>]) -> bool {
    let sidebar = &mut config.sidebar;
    let mut changed = false;
    card(ui, p, |ui| {
        setting_row(ui, p, "Badge counts", "Show counts beside tools.", |ui| {
            changed |= toggle_switch(ui, p, &mut sidebar.show_badges, "Badge counts");
        });
        for category in ToolCategory::ALL {
            row_rule(ui, p);
            let mut shown = !sidebar.hidden_categories.contains(&category);
            let title = category.title();
            ui.push_id(category, |ui| {
                option_row(ui, p, category.icon(), title, false, |ui| {
                    if toggle_switch(ui, p, &mut shown, title) {
                        if shown {
                            sidebar.hidden_categories.remove(&category);
                        } else {
                            sidebar.hidden_categories.insert(category);
                        }
                        changed = true;
                    }
                });
                if !shown {
                    return;
                }
                let mut rows = tools.iter().filter(|t| t.category == category).peekable();
                if rows.peek().is_none() {
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        ui.label(muted(p, "No plugin screens available."));
                    });
                    ui.add_space(2.0);
                }
                for tool in rows {
                    let key = tool.key.as_ref();
                    let pinned = sidebar.pinned_tools.contains(key);
                    let mut visible = !sidebar.hidden_tools.contains(key);
                    ui.push_id(key, |ui| {
                        option_row(ui, p, tool.icon, tool.label, true, |ui| {
                            if toggle_switch(ui, p, &mut visible, tool.label) {
                                sidebar.set_tool_visible(key, visible);
                                changed = true;
                            }
                            let hint = if pinned { "Unpin from sidebar" } else { "Pin to sidebar" };
                            let hint = format!("{hint} · {}", tool.label);
                            if IconButton::new(Icon::Pin, &hint).small().active(pinned).show(ui, p).clicked() {
                                sidebar.toggle_pin(key);
                                changed = true;
                            }
                            if !tool.enabled {
                                ui.label(muted(p, "Off in Plugins"));
                            }
                        });
                    });
                }
            });
        }
    });
    changed
}

/// A short row with a fixed trailing column, even in the narrow Settings layout.
fn option_row(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, nested: bool, controls: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(32.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let mut right = ui.new_child(
        egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(Align::Center)),
    );
    right.spacing_mut().item_spacing.x = 10.0;
    controls(&mut right);
    let x = rect.left() + if nested { 20.0 } else { 0.0 };
    let y = rect.center().y;
    let color = if nested { p.foreground_muted } else { p.accent_text() };
    paint_icon(ui, icon, Pos2::new(x + 8.0, y), 15.0, color);
    let weight = if nested { Weight::Regular } else { Weight::SemiBold };
    let max_w = (right.min_rect().left() - x - 32.0).max(1.0);
    let label = truncated_galley(ui.painter(), title, ui_font(weight, 13.0), p.foreground, max_w);
    let is_cut = label.elided;
    let top = row_galley_top(ui.painter(), y, &label);
    ui.painter().galley(Pos2::new(x + 24.0, top), label, p.foreground);
    if is_cut {
        tooltip(resp, p, title, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_sidebar_controls_reorder_pin_hide_and_reset() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut config = AppConfig { settings_level: SettingsLevel::Standard, ..Default::default() };
        let mut action = SettingsAction::default();
        let host = AotPluginHost::default();
        let plugins = PluginsView {
            connected: false, manager_install: None, repo_host: None, workspace_folder: None,
            gallery: &Default::default(), features: Default::default(), plugins: &[], catalog: &[],
            logs: &Default::default(), aot: &host,
        };
        let mut frame = |config: &mut AppConfig, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(780.0, 5000.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                show_sidebar_section(ui, config, &Palette::for_theme(ThemeKind::Light), plugins, &mut action);
            });
            let tree = out.platform_output.accesskit_update.take().unwrap();
            out.drop_without_applying_deltas();
            tree.nodes.into_iter().filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                let center = Pos2::new((bounds.x0 + bounds.x1) as f32, (bounds.y0 + bounds.y1) as f32) * 0.5;
                Some((node.label()?.to_owned(), center))
            }).collect::<HashMap<_, _>>()
        };
        let controls = frame(&mut config, Vec::new());
        for name in ["Pin Manager chat", "Tasks card", "Working", "Tools", "Badge counts", "Agents", "Subagents", "CPU use", "Nest projects"] {
            assert!(controls.contains_key(name), "{name}");
        }
        let mut click = |config: &mut AppConfig, name: &str| {
            let controls = frame(config, Vec::new());
            let pos = controls[name];
            frame(config, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(config, vec![egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                }]);
            }
        };
        click(&mut config, "Move up · Tools");
        assert_eq!(config.sidebar.order[3], SidebarSection::Tools);
        click(&mut config, "Pin to sidebar · Map");
        assert!(config.sidebar.pinned_tools.contains("hexu-ui-map"));
        click(&mut config, "Badge counts");
        assert!(!config.sidebar.show_badges);
        click(&mut config, "Views & insights");
        assert!(config.sidebar.hidden_categories.contains(&ToolCategory::Views));
        click(&mut config, "Reset sidebar defaults");
        click(&mut config, "Cancel");
        assert!(config.sidebar.pinned_tools.contains("hexu-ui-map"), "asking changes nothing");
        click(&mut config, "Reset sidebar defaults");
        click(&mut config, "Reset sidebar");
        assert_eq!(config.sidebar, Default::default());
        assert!(action.sidebar_reset && action.config_changed);
    }
}
