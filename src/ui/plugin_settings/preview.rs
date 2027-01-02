use super::*;
use crate::plugins::{Gallery, inspection::Picture};

pub(super) fn icon(id: &str) -> Icon {
    match crate::plugins::canonical_plugin_id(id) {
        "sortie" => Icon::Cloud,
        "cua-driver" | "computer-use" => Icon::Monitor,
        "subscriptions" => Icon::Wallet,
        "alias" => Icon::SquareSlash,
        "cleanup" => Icon::BrushCleaning,
        "daybreak" => Icon::Sunrise,
        "yolo" => Icon::Zap,
        "nested-workspaces" => Icon::FolderGit2,
        "hexu-ui-skills" => Icon::Blocks,
        "hexu-ui-schedules" => Icon::CalendarDays,
        "hexu-ui-shared-board" => Icon::MessageSquare,
        "hexu-ui-agent-graph" => Icon::Waypoints,
        "hexu-ui-agent-arena" => Icon::Swords,
        "hive" => Icon::Hive,
        "hexu-ui-resources" => Icon::Gauge,
        "hexu-ui-map" => Icon::LayoutGrid,
        "hexu-ui-sweep" => Icon::Archive,
        "hexu-ui-import-sessions" => Icon::Import,
        "quick-terminal" => Icon::SquareTerminal,
        "paseo-statistics" => Icon::ChartColumn,
        "hexu-ui-bug-reports" => Icon::Bug,
        "visual-ask" => Icon::Sparkles,
        "manager" | "paseo-manager" | "hexu-ui-manager" => Icon::Users,
        _ => Icon::Puzzle,
    }
}

#[derive(Clone, Default)]
pub(super) struct Slide {
    index: usize,
    zoomed: bool,
}

impl Slide {
    fn step(&mut self, count: usize, step: isize) {
        self.index = (self.index as isize + step).rem_euclid(count.max(1) as isize) as usize;
    }

    fn navigation(&mut self, ui: &mut Ui, p: &Palette, count: usize) {
        if count <= 1 {
            return;
        }
        ui.spacing_mut().item_spacing.x = 6.0;
        if IconButton::new(Icon::ChevronLeft, "Previous screenshot")
            .small()
            .show(ui, p)
            .clicked()
        {
            self.step(count, -1);
        }
        ui.label(muted(p, format!("{} / {count}", self.index + 1)));
        if IconButton::new(Icon::ChevronRight, "Next screenshot")
            .small()
            .show(ui, p)
            .clicked()
        {
            self.step(count, 1);
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    entry: &Entry<'_>,
    gallery: &Gallery,
    images: &[Picture],
    slide: &mut Slide,
) {
    let count = images.len();
    slide.index = slide.index.min(count.saturating_sub(1));
    let frame_radius = if p.macos9 || p.win2k || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        6
    };
    let paint = |ui: &Ui, rect: Rect, index| {
        if let Some(texture) = images
            .get(index)
            .and_then(|pic| gallery.pictures.texture(ui.ctx(), gallery.revision, pic))
            && texture.resolution_vec2().x > 0.0
            && texture.resolution_vec2().y > 0.0
        {
            let size = texture.resolution_vec2();
            let fit = (rect.width() / size.x).min(rect.height() / size.y);
            let target = Rect::from_center_size(rect.center(), size * fit);
            ui.painter().rect_filled(rect, frame_radius, p.surface0);
            egui::Image::new(&texture).corner_radius(frame_radius).paint_at(ui, target);
        } else {
            miniature(ui, p, rect, entry);
        }
    };
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, (width * 0.45).clamp(145.0, 250.0)), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Enlarge {} preview", entry.title)));
    if response.clicked() {
        slide.zoomed = true;
    }
    if ui.is_rect_visible(rect) {
        paint(ui, rect, slide.index);
        let hot = response.hovered() || response.has_focus();
        let border = if hot { p.hover_border() } else { p.border };
        ui.painter().rect_stroke(
            rect,
            frame_radius,
            Stroke::new(if hot { 2.0 } else { 1.0 }, border),
            StrokeKind::Inside,
        );
        paint_focus_ring(ui, p, rect.expand(2.0), &response);
        let mark = rect.right_bottom() - Vec2::splat(18.0);
        ui.painter().circle(mark, 12.0, p.surface1, Stroke::new(1.0, border));
        paint_icon(
            ui,
            Icon::Maximize2,
            mark,
            14.0,
            if hot { p.foreground } else { p.foreground_muted },
        );
    }
    let response = tooltip(response, p, "Enlarge preview", None);
    if count > 1 {
        ui.add_space(6.0);
        ui.horizontal(|ui| slide.navigation(ui, p, count));
    }
    if !slide.zoomed {
        return;
    }
    let ctx = ui.ctx();
    let panel = Id::unique("plugin_preview");
    let mut close = super::super::widgets::dialog_backdrop(ctx, p, panel);
    ctx.input_mut(|input| {
        let mut key = |key| input.consume_key(egui::Modifiers::NONE, key);
        close |= key(egui::Key::Escape);
        if count > 1 && key(egui::Key::ArrowLeft) {
            slide.step(count, -1);
        }
        if count > 1 && key(egui::Key::ArrowRight) {
            slide.step(count, 1);
        }
    });
    let modal_radius = if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    };
    egui::Area::new(panel)
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let shown = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .shadow(p.shadow(ui.visuals().window_shadow))
                .inner_margin(12)
                .corner_radius(modal_radius)
                .show(ui, |ui| {
                    let size = (ctx.viewport_rect().size() - Vec2::new(64.0, 116.0)).max(Vec2::splat(100.0));
                    ui.set_width(size.x);
                    ui.allocate_ui_with_layout(
                        Vec2::new(size.x, ui_row(CONTROL_HEIGHT)),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            close |= IconButton::new(Icon::X, "Close preview").show(ui, p).clicked();
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(entry.title)
                                            .font(ui_font(Weight::SemiBold, 14.0))
                                            .color(p.foreground),
                                    )
                                    .truncate(),
                                );
                                slide.navigation(ui, p, count);
                            });
                        },
                    );
                    ui.add_space(8.0);
                    let rect = ui.allocate_exact_size(size, Sense::hover()).0;
                    paint(ui, rect, slide.index);
                });
            if let Some(g) = p.glass {
                crate::ui::glass::paint_glass_overlay_chrome(
                    ui.painter(),
                    shown.response.rect,
                    f32::from(modal_radius.nw),
                    g,
                    0.92,
                );
            }
        });
    if close {
        slide.zoomed = false;
        response.request_focus();
    }
}

fn miniature(ui: &Ui, p: &Palette, rect: Rect, entry: &Entry<'_>) {
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    let square = p.win2k || p.macos9 || p.nextstep;
    painter.rect_filled(rect, if square { 0 } else if p.winxp { 4 } else { 6 }, p.surface0);
    let scale = (rect.width() / 394.0).min(rect.height() / 194.0);
    let origin = (rect.center() - Vec2::new(185.0, 86.0) * scale).round();
    let at = |x, y| (origin + Vec2::new(x, y) * scale).round();
    let block = |x, y, w, h, radius, color| {
        painter.rect_filled(
            Rect::from_min_size(at(x, y), Vec2::new(w, h) * scale),
            if square { 0.0 } else { radius * scale },
            color,
        );
    };
    let text = |x, y, w: f32, s, color| {
        let pos = at(x, y);
        paint_truncated_text(
            &painter,
            pos.x,
            pos.y,
            w * scale,
            s,
            ui_font(Weight::Medium, (11.0 * scale).clamp(8.0, 22.0)),
            color,
        );
    };
    let glyph = |x, y, icon, color| paint_icon(ui, icon, at(x, y), 14.0 * scale, color);
    let accent = p.accent_text();
    let muted = p.foreground_muted;
    let fg = p.foreground;
    block(0.0, 0.0, 370.0, 172.0, 8.0, p.surface1);
    block(0.0, 0.0, 370.0, 31.0, 6.0, p.surface2);
    glyph(17.0, 15.0, icon(entry.id), accent);
    text(32.0, 15.0, 250.0, entry.title, fg);
    for x in [326.0, 340.0, 354.0] {
        painter.circle_filled(at(x, 15.0), 3.0 * scale, muted);
    }
    let canonical = crate::plugins::canonical_plugin_id(entry.id);
    match canonical {
        "hexu-ui-agent-graph" | "hive" | "manager" | "hexu-ui-manager" => {
            let graph = canonical == "hexu-ui-agent-graph";
            let nodes = if graph {
                [
                    (183., 99.),
                    (85., 78.),
                    (286., 79.),
                    (123., 144.),
                    (243., 137.),
                    (326., 122.),
                    (40., 117.),
                    (215., 53.),
                ]
            } else {
                [
                    (57., 100.),
                    (176., 65.),
                    (176., 134.),
                    (306., 50.),
                    (306., 82.),
                    (306., 119.),
                    (306., 151.),
                    (110., 100.),
                ]
            };
            for (from, to) in [(0, 1), (0, 2), (1, 3), (1, 4), (2, 5), (2, 6), (0, 7)] {
                let pos = |i: usize| at(nodes[i].0, nodes[i].1);
                painter.line_segment([pos(from), pos(to)], Stroke::new(1.4 * scale, p.border_accent));
            }
            for (i, (x, y)) in nodes.into_iter().enumerate() {
                let color = if i == 0 {
                    accent
                } else if i % 3 == 0 {
                    p.status_success
                } else {
                    muted
                };
                if graph || i == 7 {
                    let r = if i == 0 { 14.0 } else { 7.0 };
                    painter.circle_filled(at(x, y), (r + 5.0) * scale, color.gamma_multiply(0.15));
                    painter.circle_filled(at(x, y), r * scale, color);
                } else {
                    block(x - 40., y - 12., 80., 24., 5., p.surface2);
                    glyph(x - 28., y, Icon::Bot, color);
                    text(
                        x - 16.,
                        y,
                        52.,
                        ["Lead", "Build", "Test", "Client", "Server", "Unit", "UI"][i],
                        fg,
                    );
                }
            }
        }
        "paseo-statistics" | "hexu-ui-resources" | "subscriptions" => {
            let accounts = canonical == "subscriptions";
            let metrics = match canonical {
                "paseo-statistics" => [("Tokens", "2.4M"), ("Cost", "$18.30"), ("Lines", "+938")],
                "hexu-ui-resources" => [("CPU", "34%"), ("Memory", "4.8 GB"), ("Disk", "18 GB")],
                _ => [("Account", "Personal"), ("5 hours", "74% left"), ("Weekly", "42% left")],
            };
            for (i, (name, value)) in metrics.into_iter().enumerate() {
                let x = 12. + i as f32 * 117.;
                block(x, 43., 111., 45., 5., p.surface2);
                text(x + 9., 56., 95., name, muted);
                text(x + 9., 74., 95., value, fg);
            }
            if accounts {
                for (y, name, w) in [(111., "Personal", 170.), (143., "Work", 96.)] {
                    glyph(24., y, Icon::CircleUserRound, accent);
                    text(40., y, 85., name, fg);
                    block(127., y - 3., 216., 6., 3., p.surface3);
                    block(127., y - 3., w, 6., 3., accent);
                }
            } else {
                for (i, h) in [
                    16., 24., 15., 38., 28., 32., 46., 33., 51., 29., 31., 36., 55., 42., 35., 54., 60., 44.,
                ]
                .into_iter()
                .enumerate()
                {
                    block(
                        14. + i as f32 * 19.2,
                        157. - h,
                        14.,
                        h,
                        2.,
                        if i == 16 { accent } else { p.border_accent },
                    );
                }
            }
        }
        "hexu-ui-agent-arena" | "cua-driver" | "computer-use" => {
            let arena = canonical == "hexu-ui-agent-arena";
            for (i, title) in if arena {
                ["Agent A", "Agent B"]
            } else {
                ["This computer", "Private desktop"]
            }
            .into_iter()
            .enumerate()
            {
                let x = 12. + i as f32 * 178.;
                block(x, 44., 168., 112., 6., p.surface2);
                glyph(x + 18., 62., if arena { Icon::Bot } else { Icon::Monitor }, accent);
                text(x + 34., 62., 128., title, fg);
                if arena {
                    for (j, w) in [101., 132., 81., 110.].into_iter().enumerate() {
                        block(
                            x + 14.,
                            83. + j as f32 * 13.,
                            w - i as f32 * 15.,
                            5.,
                            2.,
                            muted.gamma_multiply(0.5),
                        );
                    }
                    glyph(x + 146., 139., if i == 0 { Icon::Star } else { Icon::Check }, accent);
                } else {
                    block(x + 18., 78., 132., 65., 4., p.surface0);
                    block(x + 25., 85., 31., 51., 2., p.surface3);
                    block(x + 61., 85., 82., 32., 2., p.accent.gamma_multiply(0.10));
                    glyph(x + 102., 101., Icon::Monitor, accent);
                }
            }
        }
        "yolo" | "daybreak" => {
            let yolo = canonical == "yolo";
            let label = if yolo { "Auto-approve requests" } else { "Daybreak" };
            block(12., 43., 346., 49., 6., p.surface2);
            glyph(34., 67., icon(entry.id), accent);
            text(53., 67., 220., label, fg);
            block(300., 58., 36., 18., 9., p.accent);
            painter.circle_filled(at(327., 67.), 6.5 * scale, p.accent_foreground);
            if yolo {
                for (i, duration) in ["15 min", "30 min", "1 hour"].into_iter().enumerate() {
                    let x = 12. + 117. * i as f32;
                    block(x, 104., 111., 30., 6., if i == 0 { p.accent } else { p.surface2 });
                    text(
                        x + 35.,
                        119.,
                        70.,
                        duration,
                        if i == 0 { p.accent_foreground } else { fg },
                    );
                }
                text(16., 151., 310., "12 min left   ·   3 requests approved", muted);
            } else {
                block(12., 103., 346., 55., 6., p.surface0);
                text(26., 119., 240., "/daybreak", fg);
                glyph(34., 144., Icon::Sunrise, accent);
                text(49., 144., 140., "Codex", muted);
                glyph(335., 138., Icon::CircleArrowUp, accent);
            }
        }
        "hexu-ui-sweep" => {
            text(15., 53., 200., "Quiet workspaces", muted);
            text(305., 53., 50., "1 / 8", fg);
            block(14., 69., 342., 86., 7., p.surface2);
            glyph(37., 93., Icon::FolderGit2, accent);
            text(55., 93., 110., "Client", fg);
            text(154., 93., 184., "Quiet for 9 days", muted);
            for (x, label) in [(29., "Keep"), (191., "Archive")] {
                block(x, 116., 150., 27., 5., p.surface1);
                text(x + 50., 130., 98., label, fg);
            }
        }
        "sortie" => {
            for (y, name, cpu, ram) in [(68., "build-linux", 72., 44.), (128., "test-suite", 28., 63.)] {
                block(14., y - 22., 342., 54., 6., p.surface0);
                glyph(30., y - 5., Icon::CirclePlay, p.status_success);
                text(44., y - 5., 180., name, fg);
                text(276., y - 5., 74., "Running", fg);
                for (x, label, value) in [(26., "CPU", cpu), (190., "RAM", ram)] {
                    text(x, y + 15., 40., label, muted);
                    block(x + 42., y + 13., 100., 4., 2., p.border);
                    block(x + 42., y + 13., value, 4., 2., accent);
                }
            }
        }
        id => {
            let rows = match id {
                "alias" => [
                    ("/review", "Review changes"),
                    ("/fix", "Repair failing tests"),
                    ("/ship", "Prepare release"),
                ],
                "cleanup" => [
                    ("Stuck agents", "End"),
                    ("Quiet workspaces", "Archive"),
                    ("Old projects", "Review"),
                ],
                "hexu-ui-bug-reports" => [
                    ("Crash log", "Investigating"),
                    ("Missing tab", "Write a fix"),
                    ("Scroll position", "Fixed"),
                ],
                "hexu-ui-import-sessions" => [
                    ("Claude Code", "12 sessions"),
                    ("Codex", "8 sessions"),
                    ("Selected", "Import"),
                ],
                "hexu-ui-skills" => [
                    ("Installed skills", "12"),
                    ("Updates", "3 available"),
                    ("Skill directory", "Browse"),
                ],
                "hexu-ui-schedules" => [
                    ("Daily summary", "09:00"),
                    ("Test suite", "Every hour"),
                    ("Weekly review", "Friday"),
                ],
                "nested-workspaces" => [
                    ("Project", "3 workspaces"),
                    ("    Client", "2 agents"),
                    ("    Server", "1 agent"),
                ],
                "quick-terminal" => [("$ git status", "main"), ("$ cargo test", "Passed"), ("$ _", "Shell")],
                "hexu-ui-map" => [
                    ("Workspaces", "Activity"),
                    ("Client", "2 active"),
                    ("Backend", "4 active"),
                ],
                "hexu-ui-shared-board" => [
                    ("Shared Board", "Connected"),
                    ("Pinned", "Release checklist"),
                    ("Members", "3 online"),
                ],
                "visual-ask" => [
                    ("Visual Ask", "Interactive"),
                    ("Queue", "2 pending"),
                    ("Playground", "9 widgets"),
                ],
                _ => [("Plugin", entry.title), ("Source", entry.id), ("Interface", "Overview")],
            };
            for (i, (name, value)) in rows.into_iter().enumerate() {
                let y = 61. + i as f32 * 41.;
                block(12., y - 18., 346., 36., 5., p.surface2);
                glyph(
                    31.,
                    y,
                    if i == 0 { icon(id) } else { Icon::CircleCheck },
                    if i == 0 { accent } else { muted },
                );
                text(50., y, 156., name, fg);
                block(
                    210.,
                    y - 11.,
                    137.,
                    22.,
                    5.,
                    if i == 0 {
                        p.accent.gamma_multiply(0.10)
                    } else {
                        p.surface1
                    },
                );
                text(220., y, 118., value, if i == 0 { accent } else { fg });
            }
        }
    }
}

#[test]
fn carousel_wraps_and_handles_missing_images() {
    let mut slide = Slide::default();
    slide.step(3, -1);
    assert_eq!(slide.index, 2);
    slide.step(3, 1);
    assert_eq!(slide.index, 0);
    slide.step(0, -1);
    assert_eq!(slide.index, 0);
}
