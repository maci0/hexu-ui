use super::*;
use crate::ui::titlebar::{WindowButton, paint_window_glyph};
use crate::ui::widgets::{cached_no_wrap_galley, key_cap, paint_focus_ring, row_galley_top};

fn grid(
    ui: &mut Ui,
    count: usize,
    cols: usize,
    height: f32,
    mut cell: impl FnMut(&mut Ui, usize, Rect, egui::Response),
) {
    let width = ui.available_width();
    let gap = 8.0;
    let edge = |i| ((width + gap) * i as f32 / cols as f32).floor();
    for start in (0..count).step_by(cols) {
        if start != 0 {
            ui.add_space(gap);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for i in 0..cols.min(count - start) {
                let size = Vec2::new(edge(i + 1) - edge(i) - gap, height);
                let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                cell(ui, start + i, rect, resp);
            }
        });
    }
}

pub(super) fn specimens(ui: &mut Ui, p: &Palette, c: &AppConfig) {
    let term = TerminalPalette::resolve(c.terminal_theme, p);
    let samples = [
        ("Interface", "New workspace", Weight::Medium.font_id(c.ui_font_size)),
        ("Conversation", "Ready to ship.", FontId::proportional(c.content_font_size)),
        ("Code", "let x = 42;", mono_font::face(c.code_font_size, false, false)),
        ("Terminal", "$ git status", mono_font::face(c.terminal_font_size, false, false)),
    ];
    let cols = if ui.available_width() >= ui_row(600.0) {
        4
    } else if ui.available_width() >= ui_row(290.0) {
        2
    } else {
        1
    };
    grid(ui, 4, cols, ui_row(72.0), |ui, i, rect, resp| {
        let (name, sample, font) = &samples[i];
        let (bg, fg) = if i == 3 { (term.background, term.foreground) } else { (p.surface2, p.foreground) };
        ui.painter().rect(rect, 6, bg, Stroke::new(1.0, p.border), StrokeKind::Inside);
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        let hot = resp.hovered() || resp.has_focus();
        let glow = crate::motion::hover(resp.id, hot);
        if glow > 0.0 {
            ui.painter().rect_stroke(
                rect,
                6,
                Stroke::new(2.0, p.border_focus.gamma_multiply(glow)),
                StrokeKind::Inside,
            );
        }
        paint_focus_ring(ui, p, rect.expand(2.0), &resp);
        let line = |y, text, font| {
            paint_truncated_text(
                ui.painter(),
                rect.left() + 12.0,
                rect.top() + ui_row(y),
                (rect.width() - 24.0).max(1.0),
                text,
                font,
                fg,
            );
        };
        line(18.0, *name, ui_font(Weight::SemiBold, 11.0));
        line(46.0, *sample, font.clone());
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("Adjust {name} size, {} px", font.size),
            )
        });
        if resp.clicked() {
            ui.data_mut(|d| d.insert_temp(egui::Id::unique("settings/font_focus"), *name));
        }
    });
}

pub(super) fn focus_specimen(ui: &Ui, label: &str, resp: &egui::Response) {
    let key = egui::Id::unique("settings/font_focus");
    if ui.data(|d| d.get_temp::<&'static str>(key)) == Some(label) {
        ui.data_mut(|d| d.remove::<&'static str>(key));
        resp.request_focus();
        resp.scroll_to_me(Some(Align::Center));
    }
}

pub(super) fn density(ui: &mut Ui, p: &Palette, c: &mut AppConfig) -> bool {
    let before = c.density;
    let cols = if ui.available_width() >= ui_row(375.0) { 3 } else { 1 };
    grid(ui, 3, cols, ui_row(84.0), |ui, i, rect, resp| {
        let preset = DensityPreset::ALL[i];
        let selected = before == preset;
        choice(ui, p, rect, &resp, selected, preset.label());
        let pitch = (preset.sidebar_row_height() / 3.0).round();
        for n in 0..3 {
            let pos = rect.left_top() + Vec2::new(14.0, 12.0 + pitch * n as f32);
            ui.painter().circle_filled(pos, 2.0, p.foreground_muted);
            let width = (rect.width() - 34.0).max(0.0) * [0.75, 1.0, 0.6][n];
            ui.painter().rect_filled(
                Rect::from_min_size(pos + Vec2::new(8.0, -2.0), Vec2::new(width.round(), 4.0)),
                2,
                p.foreground_muted,
            );
            if preset == DensityPreset::Comfortable {
                ui.painter().rect_filled(
                    Rect::from_min_size(pos + Vec2::new(8.0, 4.0), Vec2::new((width * 0.6).round(), 2.0)),
                    1,
                    p.foreground_extra_muted,
                );
            }
        }
        if tooltip(resp, p, preset.description(), None).clicked() {
            c.density = preset;
        }
    });
    before != c.density
}

fn choice(ui: &Ui, p: &Palette, rect: Rect, resp: &egui::Response, selected: bool, label: &str) {
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let radius = CornerRadius::same(if p.winxp { 4 } else { 8 });
    ui.painter().rect_filled(rect, radius, if selected { p.surface2 } else { p.surface1 });
    paint_hover(ui, p, resp.id, rect, radius, resp.hovered());
    let stroke = if selected {
        Stroke::new(2.0, p.accent_bright)
    } else if resp.hovered() || resp.has_focus() {
        Stroke::new(1.0, p.hover_border())
    } else {
        Stroke::new(1.0, p.border)
    };
    ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    paint_focus_ring(ui, p, rect.expand(2.0), resp);
    let y = rect.bottom() - ui_row(18.0);
    paint_truncated_text(
        ui.painter(),
        rect.left() + 12.0,
        y,
        (rect.width() - if selected { 38.0 } else { 24.0 }).max(1.0),
        label,
        ui_font(Weight::Medium, 13.0),
        p.foreground,
    );
    if selected {
        paint_icon(ui, Icon::Check, Pos2::new(rect.right() - 17.0, y), 14.0, p.accent_text());
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), selected, label));
}

pub(super) fn alerts(ui: &mut Ui, p: &Palette, c: &mut AppConfig) -> bool {
    let before = c.alert_mode();
    let cols = if ui.available_width() >= ui_row(400.0) { 3 } else { 1 };
    grid(ui, 3, cols, ui_row(72.0), |ui, i, rect, resp| {
        let mode = AlertMode::ALL[i];
        choice(ui, p, rect, &resp, mode == before, mode.label());
        let (icon, hint) = match mode {
            AlertMode::Standard => (Icon::BellDot, "Chosen events"),
            AlertMode::NeedsInput => (Icon::CircleQuestionMark, "Action needed"),
            AlertMode::Quiet => (Icon::BellOff, "Desktop off"),
        };
        let y = rect.top() + ui_row(20.0);
        paint_icon(ui, icon, Pos2::new(rect.left() + 20.0, y), 16.0, p.foreground);
        paint_truncated_text(
            ui.painter(),
            rect.left() + 34.0,
            y,
            (rect.width() - 46.0).max(1.0),
            hint,
            ui_font(Weight::Regular, 11.0),
            p.foreground_muted,
        );
        if resp.clicked() && mode != before {
            c.set_alert_mode(mode);
        }
    });
    before != c.alert_mode()
}

pub(super) fn window(ui: &mut Ui, p: &Palette, style: TitlebarStyle) {
    let custom = style == TitlebarStyle::Custom;
    let glass = custom && p.glass.is_some_and(|g| g.kind == crate::theme::GlassKind::LiquidGlass);
    let height = if p.win2k { 26.0 } else { 36.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(height)), Sense::hover());
    ui.add_space(10.0);
    let bar = rect.shrink2(Vec2::new(0.0, 3.0));
    if p.macos9 {
        return crate::macos9::preview_bar(ui.painter(), bar);
    }
    if p.win2k || p.winxp {
        let right = crate::ui::setup::preview::paint_windows_bar(ui.painter(), p, bar);
        let mark = Pos2::new(bar.left() + 14.0, bar.center().y);
        crate::ui::home::paint_logo(ui.painter(), mark, 18.0, 0.0, mark, true);
        let start = bar.left() + 28.0;
        let font = ui_font(Weight::Bold, 12.0);
        let color = win2k::HILIGHT;
        paint_truncated_text(ui.painter(), start, mark.y, right - start - 5.0, "hexu", font, color);
        return;
    }
    if p.nextstep {
        return crate::nextstep::preview_bar(ui.painter(), bar);
    }
    ui.painter().rect(
        bar,
        5,
        if custom { p.surface2 } else { p.surface0 },
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let y = bar.center().y;
    let title_font = ui_font(Weight::Medium, 12.0);
    let title_w = cached_no_wrap_galley(ui.painter(), "hexu", title_font.clone(), p.foreground)
        .size()
        .x;
    let start = if glass {
        for (i, color) in [p.dot_danger, p.dot_warning, p.dot_success].into_iter().enumerate() {
            ui.painter().circle_filled(Pos2::new(bar.left() + 14.0 + 16.0 * i as f32, y), 5.0, color);
        }
        (bar.center().x - title_w * 0.5).max(bar.left() + 62.0)
    } else if custom {
        let mark = Pos2::new(bar.left() + 16.0, y);
        crate::ui::home::paint_logo(ui.painter(), mark, 15.0, 0.0, mark, p.dark);
        bar.left() + 32.0
    } else {
        (bar.center().x - title_w * 0.5).max(bar.left() + 10.0)
    };
    paint_truncated_text(
        ui.painter(),
        start,
        y,
        (bar.right() - start - if glass { 8.0 } else { 88.0 }).max(1.0),
        "hexu",
        title_font,
        p.foreground,
    );
    if !glass {
        let buttons = [WindowButton::Close, WindowButton::MaximizeRestore, WindowButton::Minimize];
        for (i, button) in buttons.into_iter().enumerate() {
            let center = Pos2::new(bar.right() - 16.0 - 24.0 * i as f32, y);
            paint_window_glyph(ui.painter(), center, button, false, p.foreground_muted, 1.25);
        }
    }
}

fn sample_order(sort: SidebarSort) -> [usize; 3] {
    match sort {
        SidebarSort::StatusPriority => [1, 0, 2],
        SidebarSort::UpdatedAt => [2, 0, 1],
        SidebarSort::CreatedAt => [0, 2, 1],
        SidebarSort::AlphabeticalAsc => [0, 1, 2],
        SidebarSort::AlphabeticalDesc => [2, 1, 0],
    }
}

pub(super) fn sidebar(ui: &mut Ui, p: &Palette, c: &AppConfig, tools: &[crate::ui::sidebar::tools::Tool<'_>]) {
    use crate::config::{SidebarSection, ToolCategory};
    card(ui, p, |ui| {
        let row_h = ui_row(c.density.sidebar_row_height());
        let row = |ui: &mut Ui, icon, name: &str, right: &str, indent: f32, selected: bool, detail: Option<&str>| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
            if selected {
                ui.painter().rect_filled(rect, 5, selected_fill(p));
            }
            let p = p.when_selected(selected);
            let color = p.foreground;
            let y = rect.center().y;
            let x = rect.left() + indent;
            paint_icon(ui, icon, Pos2::new(x + 12.0, y), 14.0, color);
            let galley = cached_no_wrap_galley(ui.painter(), right, ui_font(Weight::Regular, 11.0), p.foreground_muted);
            let end = rect.right() - 8.0 - galley.size().x;
            let top = row_galley_top(ui.painter(), y, &galley);
            ui.painter().galley(Pos2::new(end, top), galley, p.foreground_muted);
            let offset = if detail.is_some() { ui_row(8.0) } else { 0.0 };
            let text_w = (end - x - if right.is_empty() { 28.0 } else { 34.0 }).max(1.0);
            paint_truncated_text(
                ui.painter(),
                x + 26.0,
                y - offset,
                text_w,
                name,
                ui_font(Weight::Medium, 12.0),
                color,
            );
            if let Some(detail) = detail {
                paint_truncated_text(
                    ui.painter(),
                    x + 26.0,
                    y + offset,
                    text_w,
                    detail,
                    ui_font(Weight::Regular, 11.0),
                    p.foreground_muted,
                );
            }
        };
        let sidebar = &c.sidebar;
        let visible = |tool: &crate::ui::sidebar::tools::Tool<'_>| {
            tool.enabled && sidebar.tool_visible(tool.category, tool.key.as_ref())
        };
        let mut pins_shown = false;
        for section in sidebar.order {
            use SidebarSection::*;
            if !pins_shown && !matches!(section, Manager | Tasks) {
                pins_shown = true;
                for tool in tools.iter().filter(|t| visible(t) && sidebar.pinned_tools.contains(t.key.as_ref())) {
                    row(ui, tool.icon, tool.label, "Pinned", 0.0, false, None);
                }
            }
            let (name, fold, count) = match section {
                Manager if c.manager_pinned => {
                    row(ui, Icon::Pin, c.manager_display_name(), "", 0.0, false, None);
                    continue;
                }
                Tasks if c.timeline_tasks.use_sidebar_tasks_card() => {
                    row(ui, Icon::SquareKanban, "Tasks", "3", 0.0, false, None);
                    continue;
                }
                Inbox if sidebar.inbox.visible => ("Inbox", sidebar.inbox, "1"),
                Working if sidebar.working.visible => ("Working", sidebar.working, "2"),
                Tools if sidebar.tools.visible => ("Tools", sidebar.tools, ""),
                _ => continue,
            };
            let open = fold.start.open(false);
            let icon = if open { Icon::ChevronDown } else { Icon::ChevronRight };
            row(ui, icon, name, count, 0.0, false, None);
            if section == Tools && open {
                for category in ToolCategory::ALL {
                    let entries = tools.iter().filter(|t| t.category == category && visible(t)
                        && !sidebar.pinned_tools.contains(t.key.as_ref())).count();
                    if entries > 0 {
                        row(ui, category.icon(), category.title(), "", 14.0, false, None);
                    }
                }
            }
        }
        ui.add_space(6.0);
        hairline(ui, p);
        ui.add_space(6.0);
        row(ui, Icon::FolderOpen, "Website", if c.show_cpu_use { "36% CPU" } else { "" }, 0.0, false, None);
        for i in sample_order(c.sidebar_sort) {
            let title = ["Add search", "Fix build", "Update docs"][i];
            let branch = ["feat/search", "fix/build", "main"][i];
            let (name, other) =
                if c.workspace_names == WorkspaceNames::Branch { (branch, title) } else { (title, branch) };
            let trailing = match c.sidebar_trailing {
                SidebarTrailing::Timestamp => ["8m", "1h", "2m"][i],
                SidebarTrailing::Changes => ["+18 −2", "+4 −1", "+6"][i],
                SidebarTrailing::Provider => ["Local", "Cloud", "Team"][i],
                SidebarTrailing::None => "",
            };
            row(
                ui,
                [Icon::Play, Icon::CircleAlert, Icon::Check][i],
                name,
                trailing,
                14.0,
                i == 0,
                (c.density == DensityPreset::Comfortable).then_some(other),
            );
            if i == 0 && c.sidebar_show_agents {
                row(ui, Icon::Bot, "Search results", "", 28.0, false, None);
                if c.list_subagents {
                    row(ui, Icon::Bot, "Review tests", "", 42.0, false, None);
                }
            }
        }
        let nested = c.effective_nested_workspaces();
        row(ui, Icon::Folder, "Components", "", if nested { 14.0 } else { 0.0 }, false, None);
    });
}

fn tool_rows(display: ChatDisplay, steps: Option<AgentStepsLevel>) -> &'static [&'static str] {
    match (display, steps) {
        (ChatDisplay::CollapseTurns, _) => &["1 finished turn"],
        (_, Some(AgentStepsLevel::Simple)) => &[],
        (_, Some(AgentStepsLevel::Standard)) | (ChatDisplay::CollapseToolCalls, _) => &["2 tool calls"],
        _ => &["Read main.rs", "Run tests"],
    }
}

pub(super) fn conversation(ui: &mut Ui, p: &Palette, c: &AppConfig) {
    card(ui, p, |ui| {
        let steps = c.timeline_tasks.use_agent_steps();
        let line = ui_row(23.0);
        let tools = tool_rows(c.chat_display, steps);
        let height = (line * (2.5 + tools.len() as f32)).ceil();
        let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let width = (area.width() * c.content_width.share()).round();
        let chat = Rect::from_center_size(area.center(), Vec2::new(width, height)).round();
        let bubble = chat
            .with_min_x(chat.right() - (width * f32::from(c.user_bubble_percent) / 100.0).round())
            .with_max_y(chat.top() + line + 4.0);
        ui.painter().rect(bubble, 7, p.surface2, Stroke::new(1.0, p.border), StrokeKind::Inside);
        let label = |rect: Rect, text: &str, color| {
            paint_truncated_text(
                ui.painter(),
                rect.left() + 8.0,
                rect.center().y,
                (rect.width() - 16.0).max(1.0),
                text,
                ui_font(Weight::Medium, 12.0),
                color,
            );
        };
        label(
            bubble,
            if bubble.width() < ui_row(104.0) { "Test" } else { "Run the tests" },
            p.foreground,
        );
        let mut row = Rect::from_min_size(Pos2::new(chat.left(), bubble.bottom() + 4.0), Vec2::new(width, line));
        for name in tools {
            paint_icon(ui, Icon::ChevronRight, row.left_center() + Vec2::new(8.0, 0.0), 12.0, p.foreground_muted);
            label(row.with_min_x(row.left() + 12.0), name, p.foreground_muted);
            row = row.translate(Vec2::new(0.0, line));
        }
        label(row, if row.width() < ui_row(116.0) { "Passed." } else { "All tests passed." }, p.foreground);
        ui.add_space(8.0);
        hairline(ui, p);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
            key_cap(ui, p, c.send_shortcut.label());
            ui.label(muted(p, c.send_behavior.label()));
            badge(ui, p, Tone::Neutral, c.chat_display.label());
            if let Some(steps) = steps {
                badge(ui, p, Tone::Neutral, &format!("{} steps", steps.label()));
            }
            badge(ui, p, Tone::Neutral, &format!("{} · {}% bubble", c.content_width.label(), c.user_bubble_percent));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sort_shows_the_same_workspaces_in_a_distinct_order() {
        let orders = SidebarSort::ALL.map(sample_order);
        for (index, order) in orders.iter().enumerate() {
            assert!(!orders[..index].contains(order));
            let mut sorted = *order;
            sorted.sort_unstable();
            assert_eq!(sorted, [0, 1, 2]);
        }
    }

    #[test]
    fn conversation_respects_the_steps_override() {
        use AgentStepsLevel::*;
        use ChatDisplay::*;
        assert!(tool_rows(Full, Some(Simple)).is_empty());
        assert_eq!(tool_rows(Full, Some(Standard)), tool_rows(CollapseToolCalls, None));
        assert_eq!(tool_rows(Full, Some(Detailed)).len(), 2);
        assert_eq!(tool_rows(CollapseTurns, Some(Simple)), &["1 finished turn"]);
    }
}
