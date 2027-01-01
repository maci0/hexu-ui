use super::*;
use crate::state::CommandScope;
use crate::ui::command_center::{lists_themes, show_command_center};
use crate::ui::composer::composer_id;
use egui::{Modifiers, MouseWheelUnit, PointerButton, RawInput, Sense, TouchPhase, ViewportId, vec2};

const VIEW: Rect = Rect { min: Pos2::ZERO, max: pos2(400.0, 300.0) };

/// A window that only shows what a test paints.
struct Window {
    ctx: egui::Context,
    state: AppState,
    panes: Panes,
    changes: Changes,
    time: f64,
    /// The texts of the last frame, and where they were.
    texts: Vec<(String, Pos2)>,
    /// The textures of its images.
    images: Vec<TextureId>,
    /// Visible filled rectangles from the last frame.
    rects: Vec<Rect>,
    shapes: Vec<ClippedShape>,
    delay: Duration,
    /// The colors of the filled rectangles under the texts of the last frame.
    fills: Vec<Color32>,
    cursor: CursorIcon,
}

impl Window {
    fn new() -> Self {
        let (ctx, theme) = (egui::Context::default(), crate::theme::ThemeKind::HexuDark);
        let (url, text, config) = ("ws://127.0.0.1:6767/ws".into(), fastframe_text::detect(), Default::default());
        let mut state = AppState::new(url, None, theme, text, None, config);
        state.selected_agent_id = Some("agent".into());
        let (panes, changes) = Default::default();
        let (texts, images, rects, shapes, fills) = Default::default();
        let (delay, cursor) = (Duration::ZERO, CursorIcon::Default);
        Self { ctx, state, panes, changes, time: 0.0, texts, images, rects, shapes, delay, fills, cursor }
    }

    fn frame(&mut self, events: Vec<Event>, mut body: impl FnMut(&mut Ui)) {
        self.time += 0.01;
        let input = RawInput { screen_rect: Some(VIEW), time: Some(self.time), events, ..Default::default() };
        let changes = std::mem::take(&mut self.changes);
        let mut changes = Some(changes);
        let mut out = self.ctx.run_ui(input, |ui| {
            flow::begin_pass(false);
            motion::begin_pass();
            self.panes.begin(ui.ctx(), &self.state, changes.take().unwrap_or_default());
            body(ui);
            self.panes.end(ui.ctx());
        });
        out.textures_delta.clear();
        self.delay = out.viewport_output[&ViewportId::ROOT].repaint_delay;
        let text = |s: &ClippedShape| match &s.shape {
            Shape::Text(t) => {
                let at = s.transform_after_tessellation * t.pos;
                s.clip_rect.intersects(Rect::from_min_size(at, t.galley.size())).then(|| (t.galley.text().into(), at))
            }
            _ => None,
        };
        self.texts = out.shapes.iter().filter_map(text).collect();
        self.cursor = out.platform_output.cursor_icon;
        let fill = |s: &ClippedShape| if let Shape::Rect(rect) = &s.shape { Some(rect.fill) } else { None };
        let texts = out.shapes.iter().rposition(|s| matches!(s.shape, Shape::Text(_))).unwrap_or(0);
        self.fills = out.shapes[..texts].iter().filter_map(fill).collect();
        self.rects = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill.a() > 0 => Some(s.transform_after_tessellation.mul_rect(r.rect)),
                _ => None,
            })
            .collect();
        self.images = out.shapes.iter().map(|s| s.shape.texture_id()).filter(|id| *id != TextureId::default()).collect();
        self.shapes = out.shapes;
    }

    /// Paints until nothing is new to the window.
    fn settle(&mut self, mut body: impl FnMut(&mut Ui)) {
        for _ in 0..4 {
            self.frame(Vec::new(), &mut body);
        }
    }

    fn top_of(&self, text: &str) -> Option<f32> {
        self.texts.iter().find(|(shown, _)| shown == text).map(|(_, at)| at.y)
    }
}

fn write(ui: &Ui, at: Pos2, text: impl ToString) {
    ui.painter().text(at, egui::Align2::LEFT_TOP, text, egui::FontId::default(), Color32::WHITE);
}

fn row_part(name: &str) -> Part {
    Part::new(Pane::Conversation, Id::unique(name))
}

/// A row of a conversation, `height` high.
fn text_row(ui: &mut Ui, part: Part, height: f32, painted: &Cell<u32>, text: &str) -> f32 {
    row(ui, part, |ui| {
        painted.set(painted.get() + 1);
        let (rect, _) = ui.allocate_exact_size(vec2(100.0, height), Sense::hover());
        write(ui, rect.min, text);
        1.0
    })
}

#[test]
fn static_shapes_fold_once_and_follow_each_input() {
    let mut window = Window::new();
    window.panes = Panes::for_renderer();
    let paints = Cell::new(0);
    let triangles = |w: &Window| {
        w.ctx.tessellate(w.shapes.clone(), w.ctx.pixels_per_point()).into_iter().map(|job| {
            let Primitive::Mesh(mesh) = job.primitive else { panic!("expected a mesh") };
            (job.clip_rect, mesh)
        }).collect::<Vec<_>>()
    };
    let (mut place, mut clip) = (VIEW, VIEW);
    let (mut size, mut revision) = (12.0f32, 0u64);
    for input in ["initial", "options", "scale", "width", "clip", "size", "revision", "theme", "atlas"] {
        match input {
            "options" => window.ctx.tessellation_options_mut(|o| o.feathering = !o.feathering),
            "scale" => window.ctx.set_pixels_per_point(1.25),
            "width" => place = VIEW.with_max_x(360.0),
            "clip" => clip = VIEW.with_max_x(220.0),
            "size" => size = 16.0,
            "revision" => revision += 1,
            "theme" => window.state.palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Light),
            "atlas" => widgets::reset_atlas_next_pass(&window.ctx),
            _ => {}
        }
        let color = window.state.palette.foreground;
        let draw = |ui: &Ui| {
            for i in 0..20 {
                let at = pos2(10.0 + i as f32 * place.width() / 20.0, 20.0);
                ui.painter().circle_filled(at, 4.0, color);
                ui.painter().text(at, egui::Align2::LEFT_TOP, revision, egui::FontId::proportional(size), color);
            }
        };
        let paint = |ui: &mut Ui| {
            ui.set_clip_rect(clip);
            let key = revision << 32 | u64::from(size.to_bits());
            let part = Part { place, key, ..row_part("sample") };
            slot(ui, part, || {
                paints.set(paints.get() + 1);
                draw(ui);
            });
        };
        window.frame(Vec::new(), |ui| {
            ui.set_clip_rect(clip);
            draw(ui);
        });
        let fresh = triangles(&window);
        let before = paints.get();
        window.frame(Vec::new(), paint);
        assert!(paints.get() > before, "{input}");
        assert!(triangles(&window) == fresh, "first frame after {input}");
        for _ in 0..STILL + 2 {
            window.frame(Vec::new(), paint);
        }
        let count = paints.get();
        for _ in 0..2 {
            window.frame(Vec::new(), paint);
            assert_eq!(paints.get(), count);
            assert!(window.shapes.len() < 4);
            assert!(triangles(&window) == fresh, "replay after {input}");
        }
    }
}

#[test]
fn a_hidden_panel_cannot_miss_an_invalidation() {
    for trigger in ["theme", "scale", "options", "event", "pane"] {
        let mut window = Window::new();
        window.panes = Panes::for_renderer();
        let text = Cell::new("old");
        let paint = |ui: &mut Ui| {
            show(ui, Pane::Sidebar, VIEW, |ui| {
                for i in 0..18 {
                    write(ui, pos2(4.0, 4.0 + 15.0 * i as f32), text.get());
                }
                0.0
            });
        };
        for _ in 0..STILL + 5 {
            window.frame(Vec::new(), paint);
        }
        assert!(window.shapes.len() < 4);
        text.set("new");
        match trigger {
            "theme" => window.state.palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Light),
            "scale" => window.ctx.set_pixels_per_point(1.25),
            "options" => window.ctx.tessellation_options_mut(|o| o.feathering = !o.feathering),
            "event" => window.changes.everything(),
            _ => window.changes.pane(Pane::Sidebar),
        }
        window.settle(|_| {});
        window.frame(Vec::new(), paint);
        assert_eq!(window.top_of("new"), Some(4.0), "{trigger}");
    }
}

#[test]
fn a_panel_is_painted_again_only_when_something_changed_it() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            painted.set(painted.get() + 1);
            write(ui, pos2(10.0, 20.0), "kept");
            0.0
        });
    };
    let frame = |window: &mut Window, changes: Changes| {
        painted.set(0);
        window.changes = changes;
        window.frame(Vec::new(), body);
        assert_eq!(window.top_of("kept"), Some(20.0));
        painted.get()
    };
    for _ in 0..3 {
        frame(&mut window, Changes::default());
    }
    assert_eq!(frame(&mut window, Changes::default()), 0);

    let mut other = Changes::default();
    other.pane(Pane::Explorer);
    assert_eq!(frame(&mut window, other), 0);
    let mut own = Changes::default();
    own.pane(Pane::Sidebar);
    assert_eq!(frame(&mut window, own), 1);
    let mut everything = Changes::default();
    everything.everything();
    assert_eq!(frame(&mut window, everything), 1);
    changed();
    assert_eq!(frame(&mut window, Changes::default()), 1);
    assert_eq!(frame(&mut window, Changes::default()), 0);
}

#[test]
fn a_panel_is_not_stored_while_each_frame_changes_everything() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |_| {
            painted.set(painted.get() + 1);
            0.0
        });
    };
    window.settle(body);
    for i in 1..=6 {
        window.changes.everything();
        window.frame(Vec::new(), body);
        assert_eq!(KEPT.with_borrow(|kept| kept.is_empty()), i > WHOLE, "after {i} frames");
    }
    painted.set(0);
    window.settle(body);
    assert_eq!(painted.get(), 1);
}

#[test]
fn a_thread_that_asks_for_a_frame_has_everything_painted() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |_| {
            painted.set(painted.get() + 1);
            0.0
        });
    };
    window.settle(body);
    let event = || crate::client::DaemonEvent::Rtt(std::time::Duration::from_millis(1));
    for (events, expected) in [(vec![event()], 0), (vec![event(), event()], 0), (Vec::new(), 1)] {
        painted.set(0);
        let (ctx, sent) = (window.ctx.clone(), events.len());
        let (tx, rx) = crossbeam_channel::unbounded();
        let ask = move || if events.is_empty() { ctx.request_repaint() } else { crate::client::deliver(&tx, &ctx, events) };
        std::thread::spawn(ask).join().expect("a thread that asks");
        window.frame(Vec::new(), body);
        assert_eq!(painted.get(), expected, "for {sent} daemon events");
        assert_eq!(rx.try_iter().count(), sent.min(1));
    }
}

#[test]
fn a_row_moves_with_the_list_without_being_painted() {
    let mut window = Window::new();
    let (painted, scrolled) = (Cell::new(0), Cell::new(0.0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            stays_live();
            ui.add_space(100.0 - scrolled.get());
            text_row(ui, row_part("moves"), 50.0, &painted, "row");
            write(ui, ui.cursor().min, "after");
            0.0
        });
    };
    window.settle(body);
    painted.set(0);
    let (row, after) = (window.top_of("row").unwrap(), window.top_of("after").unwrap());
    scrolled.set(40.0);
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 0);
    assert_eq!((window.top_of("row"), window.top_of("after")), (Some(row - 40.0), Some(after - 40.0)));
    // Half a pixel off it would be blurred.
    scrolled.set(40.5);
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 1);
}

#[test]
fn what_moves_in_a_row_stays_visible_wherever_the_row_goes() {
    let mut window = Window::new();
    let (painted, scrolled) = (Cell::new(0), Cell::new(0.0));
    // Below the view, where rows are painted ahead.
    let start = VIEW.bottom() + MARGIN - 40.0;
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            stays_live();
            ui.advance_cursor_after_rect(Rect::from_min_size(Pos2::ZERO, vec2(1.0, start - scrolled.get())));
            row(ui, row_part("runs"), |ui| {
                painted.set(painted.get() + 1);
                let (rect, _) = ui.allocate_exact_size(vec2(100.0, 20.0), Sense::hover());
                let write = move |painter: &Painter, _: f64| {
                    let font = egui::FontId::default();
                    painter.text(rect.min, egui::Align2::LEFT_TOP, "moves", font, Color32::WHITE);
                };
                moving(ui.painter(), rect, 0.0, write);
                1.0
            });
            0.0
        });
    };
    window.settle(body);
    painted.set(0);
    let offset = window.ctx.global_style().spacing.item_spacing.y;
    for by in [400.0, 550.0, 670.0] {
        scrolled.set(by);
        window.frame(Vec::new(), body);
        assert_eq!(window.top_of("moves"), Some(start + offset - by), "moved by {by}");
    }
    assert_eq!(painted.get(), 0, "the row was kept");
}

#[test]
fn daemon_events_leave_the_rows_before_the_first_changed_one() {
    let mut window = Window::new();
    let painted = [const { Cell::new(0) }; 4];
    let body = |ui: &mut Ui| {
        let changed = first_changed_row("agent");
        show(ui, Pane::Conversation, VIEW, |ui| {
            for (i, painted) in painted.iter().enumerate() {
                let fresh_below = changed.saturating_sub(i) as f32;
                let part = Part { fresh_below, ..row_part(&format!("row {i}")) };
                text_row(ui, part, 20.0, painted, "row");
            }
            0.0
        });
    };
    window.settle(body);
    painted.iter().for_each(|count| count.set(0));
    window.changes.rows("another agent", 0);
    window.frame(Vec::new(), body);
    assert_eq!(painted.each_ref().map(Cell::get), [0, 0, 0, 0]);
    window.changes.rows("agent", 2);
    window.frame(Vec::new(), body);
    // The row before it can depend on what follows.
    assert_eq!(painted.each_ref().map(Cell::get), [0, 1, 1, 1]);
}

#[test]
fn a_part_is_painted_again_with_another_key_and_when_it_is_due() {
    let mut window = Window::new();
    let (painted, key) = (Cell::new(0), Cell::new(1));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            stays_live();
            let part = Part { place: VIEW, key: key.get(), ..row_part("keyed") };
            slot(ui, part, || {
                painted.set(painted.get() + 1);
                changes_in(2);
            });
            0.0
        });
    };
    window.settle(body);
    painted.set(0);
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 0);
    key.set(2);
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 1);
    window.time += 2.0;
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 2);
}

#[test]
fn a_kept_part_asks_for_the_frame_it_is_due_in() {
    let mut window = Window::new();
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |_| {
            changes_in(5);
            0.0
        });
    };
    window.settle(body);
    assert!(window.delay > Duration::from_secs(4) && window.delay <= Duration::from_secs(5), "{:?}", window.delay);
}

#[test]
fn the_pointer_has_a_part_painted_when_it_enters_or_leaves_something() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let area = Rect::from_min_size(pos2(50.0, 50.0), vec2(40.0, 40.0));
    let hot = Cell::new(false);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            painted.set(painted.get() + 1);
            zone(area);
            hot.set(ui.rect_contains_pointer(area));
            0.0
        });
    };
    window.settle(body);
    for (x, expected, is_hot) in [(10.0, 0, false), (60.0, 1, true), (70.0, 0, true), (120.0, 1, false)] {
        painted.set(0);
        window.frame(vec![Event::PointerMoved(pos2(x, 60.0))], body);
        // The first frame with the pointer in the panel may paint it for its widgets.
        assert!(painted.get() == expected || x == 10.0, "at {x}: {} times", painted.get());
        assert_eq!(hot.get(), is_hot, "at {x}");
    }
}

#[test]
fn a_row_the_pointer_left_is_not_painted_again_while_its_fill_fades() {
    let mut window = Window::new();
    let p = window.state.palette;
    let (painted, on, down) = (Cell::new(0), Cell::new(true), Cell::new(0.0));
    let place = Rect::from_min_size(pos2(50.0, 50.0), vec2(100.0, 20.0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW.translate(vec2(0.0, down.get())), |ui| {
            ui.advance_cursor_after_rect(Rect::from_min_size(Pos2::ZERO, vec2(1.0, place.top())));
            row(ui, Part::new(Pane::Sidebar, Id::unique("row")), |ui| {
                painted.set(painted.get() + 1);
                let (rect, response) = ui.allocate_exact_size(place.size(), Sense::hover());
                widgets::paint_hover(ui, &p, Id::unique("fill"), rect, CornerRadius::same(6), response.hovered());
                write(ui, rect.min, "row");
                1.0
            });
            0.0
        });
    };
    let mut frame = |events| {
        motion::tick(window.time, on.get());
        window.frame(events, body);
        (window.fills.clone(), motion::is_moving())
    };
    let go = |x| vec![Event::PointerMoved(pos2(x, 65.0))];
    // It fades in a panel that moves too.
    for (motion, by) in [(true, 0.0), (true, 10.0), (false, 0.0)] {
        on.set(motion);
        down.set(0.0);
        (0..4).for_each(|_| _ = frame(go(20.0)));
        (0..4).for_each(|_| _ = frame(go(60.0)));
        assert_eq!(frame(Vec::new()), (vec![widgets::hover_fill(&p)], false));
        painted.set(0);
        let (fills, moves) = frame(go(300.0));
        assert_eq!(painted.take(), 1);
        assert_eq!((fills.len(), moves), (usize::from(motion), motion));
        let mut last = fills.first().map_or(0, |fill| fill.a());
        let mut frames = 0;
        down.set(by);
        while let (fills, true) = frame(Vec::new()) {
            assert!(fills.len() == 1 && fills[0].a() <= last, "{fills:?} after {last}");
            last = fills[0].a();
            frames += 1;
            assert!(frames < 25, "it never ends");
        }
        assert!(!motion || frames > 15, "it faded in {frames} frames");
        assert_eq!((frame(Vec::new()), painted.get()), ((Vec::new(), false), 0));
    }
}

/// A panel is painted once for one reason, not again until the scroll bar is highlighted anew.
#[test]
fn a_kept_scroll_bar_stays_highlighted() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            painted.set(painted.get() + 1);
            egui::ScrollArea::vertical().show(ui, |ui| ui.allocate_space(vec2(300.0, 2000.0)));
            0.0
        });
    };
    window.frame(vec![Event::PointerMoved(pos2(50.0, 50.0))], body);
    (0..50).for_each(|_| window.frame(Vec::new(), body));
    painted.set(0);
    window.changes.pane(Pane::Sidebar);
    (0..50).for_each(|_| window.frame(Vec::new(), body));
    assert_eq!(painted.get(), 1);
}

#[test]
fn the_arrows_of_a_windows_xp_scroll_bar_follow_a_kept_row() {
    use crate::{theme, winxp};
    const ARROW: Color32 = win2k::rgb(0x4D_61_85);
    winxp::set_active(true);
    let mut window = Window::new();
    let palette = theme::Palette::for_theme(theme::ThemeKind::WinXp);
    theme::apply_palette(&window.ctx, "test", palette, &fastframe_text::detect());
    let (painted, scrolled) = (Cell::new(0), Cell::new(0.0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            stays_live();
            ui.add_space(100.0 - scrolled.get());
            row(ui, row_part("scrolls"), |ui| {
                painted.set(painted.get() + 1);
                let list = egui::ScrollArea::vertical().max_height(80.0).auto_shrink(false);
                list.show(ui, |ui| ui.allocate_space(vec2(100.0, 2000.0)));
                1.0
            });
            0.0
        });
        win2k::dress(ui.ctx());
    };
    fn top_arrow(shape: &Shape) -> f32 {
        match shape {
            Shape::Vec(shapes) => shapes.iter().map(top_arrow).fold(f32::INFINITY, f32::min),
            Shape::Mesh(mesh) => {
                let marks = mesh.vertices.iter().filter(|v| v.color == ARROW);
                marks.map(|v| v.pos.y).fold(f32::INFINITY, f32::min)
            }
            _ => f32::INFINITY,
        }
    }
    let arrows = |window: &Window| {
        let top = |s: &ClippedShape| top_arrow(&s.shape) + s.transform_after_tessellation.translation.y;
        window.shapes.iter().map(top).fold(f32::INFINITY, f32::min)
    };
    let scrolls = |window: &Window, pos: Pos2| {
        let event = Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
        let mut input = RawInput { time: Some(window.time), events: vec![event], ..Default::default() };
        win2k::steer_scroll_bars(&window.ctx, &mut input);
        win2k::undress(&window.ctx);
        matches!(input.events.as_slice(), [Event::MouseWheel { .. }])
    };
    window.settle(body);
    let top = arrows(&window);
    assert!((100.0..120.0).contains(&top), "an arrow at {top}");
    let press = pos2(VIEW.right() - 8.0, top + 2.0);
    assert!(scrolls(&window, press));
    painted.set(0);
    scrolled.set(40.0);
    window.frame(Vec::new(), body);
    assert_eq!(painted.get(), 0, "the row was kept");
    assert_eq!(arrows(&window), top - 40.0);
    assert!(scrolls(&window, press - vec2(0.0, 40.0)));
    window.frame(Vec::new(), body);
    assert!(!scrolls(&window, press + vec2(0.0, 60.0)), "nothing is there any more");
    winxp::set_active(false);
}

#[test]
fn a_tooltip_waits_for_the_pointer_without_painting_its_part() {
    let button = |ui: &mut Ui| drop(ui.add_sized([200.0, 40.0], egui::Button::new("Button")).on_hover_text("Tooltip"));
    // How often a second of movement painted it, and how long after that the tooltip came.
    let run = |kept: bool| {
        let mut window = Window::new();
        let painted = Cell::new(0);
        let body = |ui: &mut Ui| {
            if !kept {
                return button(ui);
            }
            show(ui, Pane::Sidebar, VIEW, |ui| {
                painted.set(painted.get() + 1);
                button(ui);
                0.0
            });
        };
        let moves = |window: &mut Window, x| window.frame(vec![Event::PointerMoved(pos2(x, 20.0))], body);
        window.settle(body);
        moves(&mut window, 20.0);
        window.settle(body);
        painted.set(0);
        (0..100).for_each(|i| moves(&mut window, 20.0 + i as f32));
        assert_eq!(window.top_of("Tooltip"), None);
        let (painted, rests) = (painted.get(), window.time);
        while window.top_of("Tooltip").is_none() {
            window.frame(Vec::new(), body);
            assert!(window.time < rests + 5.0, "no tooltip");
        }
        (painted, window.time - rests)
    };
    let ((painted, kept), (_, plain)) = (run(true), run(false));
    assert!(painted <= 3, "painted {painted} times in a second of movement");
    assert!((kept - plain).abs() < 0.025, "it came after {kept} s instead of {plain} s");
}

/// A tooltip is refused while another one is open and after a click. The part has to be painted again then.
#[test]
fn a_kept_part_shows_the_tooltip_that_was_refused_at_first() {
    let run = |kept: bool| {
        let mut window = Window::new();
        let body = |ui: &mut Ui| {
            for (pane, name, x) in [(Pane::Sidebar, "A", 0.0), (Pane::Conversation, "B", 200.0)] {
                let place = Rect::from_min_size(pos2(x, 0.0), vec2(200.0, 300.0));
                let buttons = |ui: &mut Ui| {
                    for (at, name) in [(10.0, format!("{name}1")), (60.0, format!("{name}2"))] {
                        let button = Rect::from_min_size(place.min + vec2(10.0, at), vec2(100.0, 30.0));
                        ui.put(button, egui::Button::new("Button")).on_hover_text(name);
                    }
                };
                if kept {
                    show(ui, pane, place, |ui| {
                        buttons(ui);
                        0.0
                    });
                } else {
                    buttons(&mut ui.new_child(UiBuilder::new().id_salt(name).max_rect(place)));
                }
            }
        };
        window.settle(body);
        let mut waits = Vec::new();
        let mut wait = |window: &mut Window, text: &str| {
            let from = window.time;
            while window.top_of(text).is_none() && window.time < from + 2.0 {
                window.frame(Vec::new(), body);
            }
            waits.push((text.to_owned(), ((window.time - from) * 100.0).round() as i32));
        };
        for (at, text) in [(pos2(30.0, 25.0), "A1"), (pos2(30.0, 75.0), "A2"), (pos2(230.0, 25.0), "B1")] {
            window.frame(vec![Event::PointerMoved(at)], body);
            wait(&mut window, text);
        }
        for pressed in [true, false] {
            let pos = pos2(230.0, 25.0);
            let click = Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            window.frame(vec![click], body);
        }
        (0..100).for_each(|_| window.frame(Vec::new(), body));
        assert_eq!(window.top_of("B1"), None);
        window.frame(vec![Event::PointerMoved(pos2(232.0, 25.0))], body);
        wait(&mut window, "B1");
        waits
    };
    let (kept, plain) = (run(true), run(false));
    assert!(plain.iter().all(|(_, wait)| *wait < 100), "{plain:?}");
    assert!(kept.iter().zip(&plain).all(|(kept, plain)| (kept.1 - plain.1).abs() < 3), "{kept:?} instead of {plain:?}");
}

#[test]
fn a_button_in_a_kept_part_takes_a_click() {
    let mut window = Window::new();
    let clicks = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            if ui.put(Rect::from_min_size(pos2(20.0, 20.0), vec2(80.0, 30.0)), egui::Button::new("go")).clicked() {
                clicks.set(clicks.get() + 1);
            }
            0.0
        });
    };
    window.settle(body);
    let pos = pos2(40.0, 35.0);
    window.frame(vec![Event::PointerMoved(pos)], body);
    window.settle(body);
    for pressed in [true, false] {
        let click = Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        window.frame(vec![click], body);
    }
    assert_eq!(clicks.get(), 1);
}

#[test]
fn the_wheel_reaches_a_panel_and_only_the_rows_that_use_it() {
    let mut window = Window::new();
    let painted = [const { Cell::new(0) }; 4];
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted[0].set(painted[0].get() + 1);
            for (i, painted) in painted.iter().enumerate().skip(1) {
                row(ui, row_part(&format!("wheel {i}")), |ui| {
                    painted.set(painted.get() + 1);
                    let (rect, _) = ui.allocate_exact_size(vec2(400.0, 80.0), Sense::hover());
                    wheel(rect, [i == 3, i == 2]);
                    0.0
                });
            }
            0.0
        });
    };
    for (y, expected) in [(40.0, [1, 0, 0, 0]), (130.0, [1, 0, 1, 0]), (220.0, [1, 0, 0, 0])] {
        window.frame(vec![Event::PointerMoved(pos2(200.0, y))], body);
        window.settle(body);
        painted.iter().for_each(|count| count.set(0));
        let turn = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 10.0),
            source: egui::MouseWheelSource::Unknown,
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        window.frame(vec![turn], body);
        assert_eq!(painted.each_ref().map(Cell::get), expected, "at {y}");
        window.settle(body);
    }
}

#[test]
fn a_panel_is_kept_under_a_resting_pointer() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted.set(painted.get() + 1);
            text_row(ui, row_part("rested on"), 50.0, &painted, "row");
            0.0
        });
    };
    window.frame(vec![Event::PointerMoved(pos2(50.0, 20.0))], body);
    window.settle(body);
    painted.set(0);
    window.settle(body);
    assert_eq!(painted.get(), 0);
}

#[test]
fn a_text_under_the_pointer_changes_the_cursor_without_being_painted() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted.set(painted.get() + 1);
            (0..5).for_each(|i| drop(ui.add(egui::Label::new(format!("Text {i}")).selectable(true))));
            0.0
        });
    };
    window.settle(body);
    painted.set(0);
    let mut cursors = Vec::new();
    for at in [pos2(10.0, 8.0), pos2(10.0, 30.0), pos2(300.0, 200.0), pos2(10.0, 8.0)] {
        window.frame(vec![Event::PointerMoved(at)], body);
        window.settle(body);
        cursors.push(window.cursor);
    }
    assert_eq!(cursors, [CursorIcon::Text, CursorIcon::Text, CursorIcon::Default, CursorIcon::Text]);
    assert_eq!(painted.get(), 0);
}

#[test]
fn a_widget_over_a_row_does_not_have_it_painted() {
    let mut window = Window::new();
    let (row_painted, lit) = (Cell::new(0), Cell::new(false));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            row(ui, row_part("row"), |ui| {
                row_painted.set(row_painted.get() + 1);
                let (_, own) = ui.allocate_exact_size(vec2(60.0, 40.0), Sense::click());
                lit.set(own.hovered());
                0.0
            });
            let over = Rect::from_min_size(pos2(120.0, 0.0), vec2(80.0, 40.0));
            let _ = ui.interact(over, ui.id().with("over"), Sense::click()).hovered();
            0.0
        });
    };
    let mut moves = |x| {
        row_painted.set(0);
        window.frame(vec![Event::PointerMoved(pos2(x, 20.0))], body);
        window.settle(body);
        (row_painted.get(), lit.get())
    };
    moves(90.0);
    // Over the other widget, which is inside of the row's rectangle, and back.
    assert_eq!([moves(150.0), moves(90.0)], [(0, false); 2]);
    assert_eq!([moves(20.0), moves(90.0)], [(1, true), (1, false)]);
}

#[test]
fn an_area_that_a_part_asked_for_has_it_painted() {
    let mut window = Window::new();
    let (painted, lit) = (Cell::new(0), Cell::new(false));
    let area = Rect::from_min_size(pos2(50.0, 50.0), vec2(40.0, 20.0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted.set(painted.get() + 1);
            lit.set(ui.rect_contains_pointer(area));
            0.0
        });
    };
    let mut moves = |x| {
        painted.set(0);
        window.frame(vec![Event::PointerMoved(pos2(x, 60.0))], body);
        window.settle(body);
        (painted.get(), lit.get())
    };
    moves(10.0);
    assert_eq!([moves(20.0), moves(60.0), moves(70.0), moves(20.0)], [(0, false), (1, true), (0, true), (1, false)]);
}

#[test]
fn a_disabled_widget_in_a_kept_part_leaves_the_pointer_to_what_is_under_it() {
    let mut window = Window::new();
    let (painted, lit) = (Cell::new(0), Cell::new(false));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted.set(painted.get() + 1);
            let place = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 40.0));
            lit.set(ui.interact(place, ui.id().with("under"), Sense::click()).hovered());
            ui.add_enabled_ui(false, |ui| ui.put(place.shrink(5.0), egui::Button::new("Off")));
            0.0
        });
    };
    window.settle(body);
    window.frame(vec![Event::PointerMoved(pos2(100.0, 20.0))], body);
    window.settle(body);
    painted.set(0);
    for _ in 0..9 {
        window.frame(Vec::new(), body);
        assert!(lit.get());
    }
    assert_eq!(painted.get(), 0);
}

/// Whatever asks for the pointer looks the same as in a window that keeps nothing.
#[test]
fn what_is_kept_follows_the_pointer() {
    let widgets = |ui: &mut Ui, i: usize| {
        let row = ui.interact(ui.max_rect().with_max_y(ui.max_rect().top() + 50.0), ui.id().with("row"), Sense::hover());
        if row.hovered() {
            ui.set_cursor_icon(CursorIcon::PointingHand);
            ui.painter().rect_filled(row.rect, 0, Color32::RED);
        }
        ui.horizontal(|ui| {
            ui.add(egui::Label::new("Text").selectable(true));
            let _ = ui.button("Button").on_hover_cursor(CursorIcon::Help);
            let (plain, _) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::hover());
            if ui.rect_contains_pointer(plain) {
                ui.painter().rect_filled(plain, 0, Color32::GREEN);
            }
            let (off, both) = (ui.add_enabled(false, egui::Button::new("Off")), ui.label("A") | ui.label("B"));
            ui.painter().rect_filled(off.rect, 0, if off.contains_pointer() { Color32::BLUE } else { Color32::BLACK });
            ui.painter().rect_filled(both.rect, 0, if both.hovered() { Color32::GOLD } else { Color32::BLACK });
            write(ui, pos2(300.0, row.rect.top()), i);
        });
    };
    let run = |kept: bool| {
        let mut window = Window::new();
        let painted = Cell::new(0);
        let body = |ui: &mut Ui| {
            let rows = |ui: &mut Ui| {
                for i in 0..5 {
                    let place = Rect::from_min_size(pos2(0.0, 50.0 * i as f32), vec2(400.0, 50.0));
                    let mut child = ui.new_child(UiBuilder::new().id_salt(i).max_rect(place));
                    let mut paint = || {
                        painted.set(painted.get() + 1);
                        widgets(&mut child, i);
                    };
                    if kept {
                        slot(ui, Part { place, ..row_part(&format!("row {i}")) }, paint);
                    } else {
                        paint();
                    }
                }
            };
            if kept {
                show(ui, Pane::Conversation, VIEW, |ui| {
                    rows(ui);
                    0.0
                });
            } else {
                rows(ui);
            }
        };
        window.settle(body);
        painted.set(0);
        let mut seen = Vec::new();
        for step in 0..400 {
            // Goes over all of it, without a period that is as long as a widget.
            let at = pos2((step * 37 % 211) as f32 * 1.9, (step * 53 % 263) as f32);
            window.frame(vec![Event::PointerMoved(at)], body);
            window.settle(body);
            seen.push((at, window.cursor, window.fills.clone(), window.texts.clone()));
        }
        (seen, painted.get())
    };
    let ((kept, painted), (plain, _)) = (run(true), run(false));
    for (kept, plain) in kept.iter().zip(&plain) {
        assert_eq!(kept, plain);
    }
    let cursors = [CursorIcon::Default, CursorIcon::Text, CursorIcon::PointingHand, CursorIcon::Help];
    assert!(cursors.iter().all(|cursor| plain.iter().any(|(_, seen, ..)| seen == cursor)), "not all of it was reached");
    assert!(painted < 2000, "painted {painted} rows");
}

/// The surface around a button must not lie on top of it once the panel is kept.
#[test]
fn a_panel_is_kept_while_the_pointer_moves_over_a_button() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            painted.set(painted.get() + 1);
            ui.add_sized([200.0, 40.0], egui::Button::new("Button"));
            0.0
        });
    };
    window.settle(body);
    window.frame(vec![Event::PointerMoved(pos2(20.0, 20.0))], body);
    window.settle(body);
    painted.set(0);
    (21..60).for_each(|x| window.frame(vec![Event::PointerMoved(pos2(x as f32, 20.0))], body));
    assert_eq!(painted.get(), 0);
}

#[test]
fn a_list_comes_to_rest_where_the_wheel_moved_it() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let offset = Cell::new(0.0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            // A floating bar fades, which asks for more frames.
            ui.spacing_mut().scroll.floating = false;
            let hidden = egui::scroll_area::ScrollBarVisibility::AlwaysHidden;
            let list = egui::ScrollArea::vertical().scroll_bar_visibility(hidden).show(ui, |ui| {
                for i in 0..40 {
                    text_row(ui, row_part(&format!("list {i}")), 20.0, &painted, &format!("row {i}"));
                }
            });
            offset.set(list.state.unclamped_offset().y);
            0.0
        });
    };
    window.frame(vec![Event::PointerMoved(pos2(50.0, 50.0))], body);
    window.settle(body);
    let top = window.top_of("row 8").expect("in view");
    let turn = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        // Glides for longer than egui waits before it calls the scrolling over.
        delta: vec2(0.0, -150.0),
        source: egui::MouseWheelSource::Unknown,
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![turn], body);
    for _ in 0..100 {
        window.frame(Vec::new(), body);
    }
    assert!((offset.get() - 150.0).abs() < 0.01, "{}", offset.get());
    let moved = top - window.top_of("row 8").expect("in view");
    assert!((moved - offset.get()).abs() < 0.01, "moved by {moved}, the offset is {}", offset.get());
}

#[test]
fn a_press_outside_the_sidebar_consumes_only_a_clean_picture() {
    for cause in ["outside", "inside", "near edge", "daemon", "stale", "changed key", "direct"] {
        let mut window = Window::new();
        let paints = Cell::new(0);
        let key = Cell::new(0);
        let body = |ui: &mut Ui| {
            show_with_key(ui, Pane::Sidebar, key.get(), VIEW.with_max_x(100.0), |ui| {
                paints.set(paints.get() + 1);
                write(ui, pos2(10.0, 30.0), "sidebar");
                0.0
            });
        };
        window.settle(body);
        let before = window.shapes.clone();
        paints.set(0);
        match cause {
            "daemon" => window.changes.everything(),
            "stale" => window.changes.pane(Pane::Sidebar),
            "changed key" => key.set(1),
            _ => {}
        }
        let x = match cause { "inside" => 50.0, "near edge" => 101.0, _ => 250.0 };
        let pos = pos2(x, 40.0);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        window.frame(vec![Event::PointerMoved(pos), button(true)], |ui| {
            if cause == "direct" { paint_direct(|| body(ui)); } else { body(ui); }
        });
        assert_eq!(paints.get(), u32::from(cause != "outside"), "{cause}");
        assert!(window.shapes == before, "{cause}");
        paints.set(0);
        window.frame(vec![button(false)], body);
        assert_eq!(paints.get(), 1, "release after {cause}");
    }
}

#[test]
fn typing_paints_only_the_message_box_and_keeps_its_input_method() {
    let mut window = Window::new();
    let (sidebar, composer) = (Cell::new(0), Cell::new(0));
    let cursor = Rect::from_min_size(pos2(30.0, 210.0), vec2(1.0, 16.0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW.with_max_y(200.0), |_| {
            sidebar.set(sidebar.get() + 1);
            0.0
        });
        show(ui, Pane::Composer, VIEW.with_min_y(200.0), |ui| {
            composer.set(composer.get() + 1);
            let field = ui.interact(VIEW.with_min_y(200.0), composer_id(), Sense::click());
            field.request_focus();
            let purpose = egui::IMEPurpose::Normal;
            let ime = IMEOutput { purpose, rect: cursor, cursor_rect: cursor, should_interrupt_composition: false };
            ui.output_mut(|o| o.ime = Some(ime));
            0.0
        });
    };
    window.settle(body);
    let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let empty = Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None });
    for (events, expected) in [
        (vec![], (0, 0)),
        (vec![key(egui::Key::A), Event::Text("a".into())], (0, 1)),
        (vec![empty], (0, 1)),
        (vec![key(egui::Key::Escape)], (1, 1)),
    ] {
        sidebar.set(0);
        composer.set(0);
        let at = Cell::new(None);
        let what = format!("{events:?}");
        window.frame(events, |ui| {
            body(ui);
            at.set(ui.output(|o| o.ime.map(|ime| ime.cursor_rect)));
        });
        assert_eq!((sidebar.get(), composer.get()), expected, "{what}");
        assert_eq!(at.get(), Some(cursor), "{what}");
    }
}

#[test]
fn writing_and_moving_in_the_palette_paints_no_panel() {
    let Window { mut state, .. } = Window::new();
    state.command_center.open_with_scope(CommandScope::All);
    let state = RefCell::new(state);
    let painted = Cell::new(0);
    let body = |ui: &mut Ui| {
        for (pane, place) in [(Pane::Sidebar, VIEW.with_max_y(200.0)), (Pane::Composer, VIEW.with_min_y(200.0))] {
            show(ui, pane, place, |_| {
                painted.set(painted.get() + 1);
                0.0
            });
        }
        show_command_center(ui.ctx(), &mut state.borrow_mut());
    };
    let mut window = Window::new();
    window.settle(body);
    let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    for (events, query, at) in [
        (vec![key(egui::Key::S), Event::Text("s".into())], "s", 0),
        (vec![key(egui::Key::Backspace)], "", 0),
        (vec![Event::Text("session".into())], "session", 0),
        (vec![key(egui::Key::ArrowDown)], "session", 1),
        (vec![key(egui::Key::ArrowUp)], "session", 0),
        (vec![Event::ModifiersChanged(Modifiers::NONE), key(egui::Key::ArrowDown), Event::ModifiersChanged(Modifiers::NONE)], "session", 1),
    ] {
        painted.set(0);
        let what = format!("{events:?}");
        window.frame(events, body);
        {
            let palette = &state.borrow().command_center;
            assert_eq!((palette.query.as_str(), palette.selected_index, painted.get()), (query, at, 0), "{what}");
        }
        window.settle(body);
    }
    painted.set(0);
    window.frame(vec![key(egui::Key::Escape)], body);
    assert!(!state.borrow().command_center.open && painted.get() == 2);

    // An arrow key may reach a theme, and preview it.
    state.borrow_mut().command_center.open_with_scope(CommandScope::All);
    window.settle(body);
    assert!(lists_themes() && state.borrow().command_center.preview_theme.is_none());
    painted.set(0);
    window.frame(vec![key(egui::Key::ArrowDown)], body);
    assert_eq!(painted.get(), 2);

    // With one previewed, a letter may end that.
    state.borrow_mut().command_center.open_with_scope(CommandScope::Themes);
    window.settle(body);
    for event in [key(egui::Key::ArrowDown), Event::Text("m".into())] {
        painted.set(0);
        window.state.command_center.preview_theme = state.borrow().command_center.preview_theme.clone();
        assert!(window.state.command_center.preview_theme.is_some());
        window.frame(vec![event], body);
        assert_eq!(painted.get(), 2);
        window.settle(body);
    }
}

#[test]
fn what_follows_a_panel_has_the_same_ids_when_it_is_kept() {
    let mut window = Window::new();
    for pane in [Pane::Tabs, Pane::Composer] {
        let ids = RefCell::new(Vec::new());
        let painted = Cell::new(0);
        let body = |ui: &mut Ui| {
            show(ui, pane, VIEW.with_max_y(40.0), |ui| {
                painted.set(painted.get() + 1);
                ui.label("a widget");
                0.0
            });
            ids.borrow_mut().push((painted.take(), ui.next_auto_id()));
        };
        window.settle(body);
        changed();
        window.frame(Vec::new(), body);
        let ids = ids.take();
        assert_eq!([ids[3].0, ids[4].0], [0, 1], "kept, then painted");
        assert!(ids.iter().all(|(_, id)| *id == ids[0].1), "{pane:?}: {ids:?}");
    }
}

#[test]
fn a_row_that_reaches_out_of_view_is_not_under_the_pointer_there() {
    let mut window = Window::new();
    let view = VIEW.with_max_y(100.0);
    let (id, hot) = (Id::unique("a tall row"), Cell::new(false));
    let body = |ui: &mut Ui| {
        ui.scope_builder(UiBuilder::new().max_rect(view), |ui| {
            ui.set_clip_rect(view);
            show(ui, Pane::Conversation, view, |ui| {
                stays_live();
                row(ui, row_part("tall"), |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(200.0, 250.0), Sense::hover());
                    ui.interact(rect, id, Sense::click());
                    zone(rect);
                    hot.set(ui.rect_contains_pointer(rect));
                    0.0
                });
                0.0
            });
        });
    };
    let is_hit = |window: &Window| window.ctx.interaction_snapshot(|s| s.contains_pointer.contains(&id));
    window.settle(body);
    for (y, expected) in [(150.0, false), (50.0, true), (150.0, false)] {
        window.frame(vec![Event::PointerMoved(pos2(20.0, y))], body);
        assert_eq!(is_hit(&window), expected, "right after the move to {y}");
        changed();
        window.settle(body);
        assert_eq!((is_hit(&window), hot.get()), (expected, expected), "at {y}");
    }
}

#[test]
fn a_part_that_is_gone_is_forgotten() {
    let mut window = Window::new();
    let painted = Cell::new(0);
    let rows = Cell::new(3);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            for i in 0..rows.get() {
                text_row(ui, row_part(&format!("gone {i}")), 20.0, &painted, "row");
            }
            0.0
        });
    };
    let kept = || KEPT.with_borrow(|kept| kept.len());
    window.settle(body);
    assert_eq!(kept(), 4);
    rows.set(1);
    changed();
    for _ in 0..2 * SWEEP {
        window.frame(Vec::new(), body);
    }
    assert_eq!(kept(), 2);
}

#[test]
fn an_image_in_a_kept_part_is_not_freed() {
    const ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="4"/></svg>"#;
    let mut window = Window::new();
    egui_extras::install_image_loaders(&window.ctx);
    let (painted, is_kept_shown, is_other_shown) = (Cell::new(0), Cell::new(true), Cell::new(false));
    let icon = |ui: &Ui, size: f32| {
        let image = egui::Image::from_bytes("bytes://project.svg", ICON);
        image.paint_at(ui, Rect::from_min_size(pos2(10.0, 10.0), Vec2::splat(size)));
    };
    let body = |ui: &mut Ui| {
        if is_kept_shown.get() {
            show(ui, Pane::Sidebar, VIEW, |ui| {
                painted.set(painted.get() + 1);
                icon(ui, 14.0);
                0.0
            });
        }
        if is_other_shown.get() {
            icon(ui, 16.0);
        }
    };
    let is_there = |window: &Window, id: TextureId| window.ctx.tex_manager().read().meta(id).is_some();
    window.settle(body);
    let [small] = window.images[..] else { panic!("one image is shown: {:?}", window.images) };

    // egui frees each size of an SVG that nothing asked for in the last frames, once there are several.
    is_other_shown.set(true);
    painted.set(0);
    for _ in 0..2 {
        window.settle(body);
    }
    assert_eq!((painted.get(), window.images.len()), (0, 2));
    assert!(window.images.contains(&small) && is_there(&window, small), "the kept part shows a texture that is gone");

    is_kept_shown.set(false);
    for _ in 0..2 * SWEEP {
        window.frame(Vec::new(), body);
    }
    assert!(!is_there(&window, small), "a part that is gone still holds its texture");
}

#[test]
fn widgets_registered_together_are_known_as_if_one_by_one() {
    let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let button = |pressed| Event::PointerButton {
        pos: pos2(15.0, 25.0),
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let frames = [
        vec![],
        vec![key(egui::Key::Tab)],
        vec![key(egui::Key::Tab)],
        vec![key(egui::Key::ArrowDown)],
        vec![Event::PointerMoved(pos2(15.0, 25.0))],
        vec![button(true)],
        vec![button(false)],
        vec![],
    ];
    let known = |together: bool, accessible: bool| {
        let ctx = egui::Context::default();
        // Only debug builds report two widgets with one id by themselves.
        ctx.options_mut(|options| options.warn_on_id_clash = true);
        if accessible {
            ctx.enable_accesskit();
        }
        let ids = [0, 1, 2, 3, 4, 2].map(|n| Id::unique(("widget", n)));
        let mut seen = Vec::new();
        for events in &frames {
            let input = RawInput { screen_rect: Some(VIEW), events: events.clone(), ..Default::default() };
            let mut clicked = false;
            let mut out = ctx.run_ui(input, |ui| {
                let senses =
                    [Sense::click(), Sense::hover(), Sense::click_and_drag(), Sense::empty(), Sense::click(), Sense::click()];
                // The last has the id of the third one, far from it.
                let widgets = ids.into_iter().zip(senses).enumerate().map(|(n, (id, sense))| {
                    let rect = Rect::from_min_size(pos2(10.0, 20.0 + 60.0 * n as f32), vec2(40.0, 20.0));
                    (rect, id, sense, true)
                });
                if together {
                    ui.interact_many(widgets);
                } else {
                    widgets.for_each(|(rect, id, sense, _)| drop(ui.interact(rect, id, sense)));
                }
                clicked = ui.ctx().read_response(ids[0]).is_some_and(|r| r.clicked());
            });
            out.textures_delta.clear();
            let (widgets, used) = ctx.viewport(|v| {
                let layer = |id| v.prev_pass.widgets.get_layer(id).copied().collect::<Vec<_>>();
                (layer(LayerId::background()), v.prev_pass.used_ids.clone())
            });
            let nodes = out.platform_output.accesskit_update.map(|update| update.nodes.len());
            seen.push((widgets, used, ctx.memory(|m| m.focused()), clicked, out.shapes.len(), nodes));
        }
        seen
    };
    for accessible in [false, true] {
        let one_by_one = known(false, accessible);
        assert_eq!(known(true, accessible), one_by_one);
        let focused: Vec<_> = one_by_one.iter().map(|frame| frame.2).collect();
        assert!(focused[1].is_some() && focused[2] != focused[1], "Tab goes from one to the next: {focused:?}");
        assert!(one_by_one.iter().any(|frame| frame.3), "the click arrives");
        assert!(one_by_one[0].4 > 0, "two widgets with one id are reported");
    }
}

/// The panel is painted in each frame while the conversation scrolls.
#[test]
fn a_scrolled_conversation_keeps_its_card_and_its_turn_rail() {
    use crate::state::{AgentEntry, TimelineRow, TimelineRowKind};
    use crate::ui::{overview::show_overview, turn_rail::RailSide, turn_rail::show_turn_rail};
    let Window { mut state, .. } = Window::new();
    let agent = crate::protocol::AgentSnapshot { id: "agent".into(), ..Default::default() };
    state.agents.insert("agent".into(), AgentEntry::from_snapshot(agent, None));
    let state = RefCell::new(state);
    let turn = |id| TimelineRow {
        id,
        time: "12:00".into(),
        ts_secs: None,
        last_height: 500.0,
        kind: TimelineRowKind::User { text: "Go".into(), images: Vec::new(), sent: None },
        turn_id: None,
        turn_metrics: Vec::new(),
    };
    let rows: Vec<_> = (0..20).map(turn).collect();
    let offset = Cell::new(0.0);
    let body = |ui: &mut Ui| {
        show(ui, Pane::Conversation, VIEW, |ui| {
            stays_live();
            let state = &mut state.borrow_mut();
            let (p, list) = (state.palette, Id::unique("list"));
            show_turn_rail(ui, &p, list, &rows, VIEW, 10_000.0, offset.get(), false, RailSide::Left, 0.0);
            show_overview(ui, state, VIEW);
            0.0
        });
    };
    let mut window = Window::new();
    window.settle(body);
    let mut painted = |to, stale| {
        offset.set(to);
        window.changes.panes = stale;
        take_counts();
        window.frame(Vec::new(), body);
        assert!(window.top_of("Overview").is_some());
        let counts = take_counts();
        assert_eq!(counts["Conversation painted"], 1);
        counts.get("Conversation row painted").copied().unwrap_or(0)
    };
    assert_eq!(painted(30.0, 0), 0);
    assert_eq!(painted(1200.0, 0), 1, "another turn is the active one");
    assert_eq!(painted(1200.0, Pane::Conversation.bit()), 2, "the agent did something");
}

#[test]
fn a_row_stays_kept_across_fractional_scale_scroll_rounding() {
    use egui::emath::GuiRounding as _;
    for scale in [1.25_f32, 1.5, 1.75] {
        let mut window = Window::new();
        window.ctx.set_pixels_per_point(scale);
        let (painted, y_pos) = (Cell::new(0), Cell::new(100.0_f32));
        let body = |ui: &mut Ui| {
            show(ui, Pane::Conversation, VIEW, |ui| {
                stays_live();
                ui.add_space(y_pos.get());
                text_row(ui, row_part("frac"), 50.0, &painted, "row");
                0.0
            });
        };
        window.settle(body);
        painted.set(0);
        for px in 1..=12 {
            y_pos.set((100.0 - px as f32 / scale).round_to_pixels(scale).round_ui());
            window.frame(Vec::new(), body);
        }
        assert_eq!(painted.get(), 0, "scale {scale} should not repaint pixel-aligned scroll steps");
        // A true half-pixel offset must still repaint to stay sharp.
        y_pos.set(100.0 - 12.5 / scale);
        window.frame(Vec::new(), body);
        assert_eq!(painted.get(), 1, "scale {scale} must repaint on half-pixel shift");
    }
}

/// How the parts below look. A change of one field has to show.
#[derive(Clone, Copy)]
struct Painted {
    text: &'static str,
    size: f32,
    color: Color32,
    fallback: Color32,
    at: Pos2,
    corner: f32,
    mesh: Color32,
    clip: Rect,
    row: &'static str,
    row_height: f32,
    moves: bool,
}

const PAINTED: Painted = Painted {
    text: "own",
    size: 14.0,
    color: Color32::WHITE,
    fallback: Color32::WHITE,
    at: pos2(20.0, 120.0),
    corner: 4.0,
    mesh: Color32::RED,
    clip: VIEW,
    row: "row",
    row_height: 30.0,
    moves: false,
};

fn paint_panel(ui: &mut Ui, look: Painted) {
    show(ui, Pane::Conversation, VIEW, |ui| {
        text_row(ui, row_part("row in a picture"), look.row_height, &Cell::new(0), look.row);
        let painter = ui.painter().with_clip_rect(look.clip);
        // Laid out anew each time, as texts are that were not shown for a while.
        let job = egui::text::LayoutJob::simple_singleline(look.text.into(), egui::FontId::proportional(look.size), look.color);
        let galley = Arc::new((*painter.layout_job(job)).clone());
        painter.galley(look.at, galley, look.fallback);
        painter.rect_filled(Rect::from_min_size(look.at, vec2(30.0, 10.0)), look.corner, Color32::BLUE);
        let mut mesh = egui::Mesh::default();
        mesh.add_colored_rect(Rect::from_min_size(look.at, vec2(5.0, 5.0)), look.mesh);
        painter.add(Shape::Vec(vec![Shape::mesh(mesh)]));
        if look.moves {
            moving(&painter, Rect::from_min_size(look.at, vec2(5.0, 5.0)), 0.0, move |painter, _| {
                painter.circle_filled(look.at, 2.0, Color32::GREEN);
            });
        }
        0.0
    });
}

#[test]
fn a_part_that_looks_as_before_a_click_takes_its_picture_over() {
    let mut window = Window::new();
    window.settle(|ui| paint_panel(ui, PAINTED));
    window.frame(vec![Event::PointerMoved(pos2(300.0, 200.0))], |ui| paint_panel(ui, PAINTED));
    let before = window.shapes.clone();
    let click = |pressed| Event::PointerButton {
        pos: pos2(300.0, 200.0),
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![click(true)], |ui| paint_panel(ui, PAINTED));
    window.frame(vec![click(false)], |ui| paint_panel(ui, PAINTED));
    assert!(KEPT.with_borrow(|kept| kept.is_empty()), "a click keeps nothing");
    take_counts();
    window.frame(Vec::new(), |ui| paint_panel(ui, PAINTED));
    let counts = take_counts();
    assert_eq!(counts.get("Conversation painted"), Some(&1));
    assert_eq!(counts.get("pictures taken over"), Some(&2), "the row and the panel");
    assert!(window.shapes == before);
}

#[test]
fn a_part_is_never_shown_with_the_picture_of_another_look() {
    type Change = fn(&mut Painted);
    let looks: [(&str, Change, u32); 11] = [
        ("text", |l| l.text = "new", 1),
        ("size", |l| l.size = 15.0, 1),
        ("color", |l| l.color = Color32::RED, 1),
        ("fallback", |l| (l.color, l.fallback) = (Color32::PLACEHOLDER, Color32::RED), 1),
        ("place", |l| l.at.x += 1.0, 1),
        ("corner", |l| l.corner = 5.0, 1),
        ("mesh", |l| l.mesh = Color32::GREEN, 1),
        ("clip", |l| l.clip = Rect::from_min_size(Pos2::ZERO, vec2(30.0, 300.0)), 1),
        ("row", |l| l.row = "wor", 0),
        ("height of a row", |l| l.row_height = 31.0, 1),
        ("something that moves", |l| l.moves = true, 1),
    ];
    for (what, change, taken) in looks {
        let mut look = PAINTED;
        change(&mut look);
        let mut window = Window::new();
        window.settle(|ui| paint_panel(ui, PAINTED));
        take_counts();
        changed();
        window.frame(Vec::new(), |ui| paint_panel(ui, look));
        assert_eq!(take_counts().get("pictures taken over").copied().unwrap_or(0), taken, "with another {what}");
        let after = std::mem::take(&mut window.shapes);
        MADE.take();
        changed();
        window.frame(Vec::new(), |ui| paint_panel(ui, look));
        assert!(window.shapes == after, "with another {what}");
    }
}

#[test]
fn wake_panes_marks_only_target_pane_dirty() {
    let mut window = Window::new();
    let (sidebar, conversation) = (Cell::new(0), Cell::new(0));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW.with_max_x(150.0), |_| {
            sidebar.set(sidebar.get() + 1);
            0.0
        });
        show(ui, Pane::Conversation, VIEW.with_min_x(150.0), |_| {
            conversation.set(conversation.get() + 1);
            0.0
        });
    };
    window.settle(body);
    sidebar.set(0);
    conversation.set(0);
    let ctx = window.ctx.clone();
    std::thread::spawn(move || wake_panes(&ctx, &[Pane::Conversation]))
        .join()
        .expect("wake thread");
    window.frame(Vec::new(), body);
    assert_eq!(sidebar.get(), 0, "unrelated panel stays retained");
    assert_eq!(conversation.get(), 1, "target panel repaints");
}

#[test]
fn liquid_glass_controls_stay_retained_and_material_switch_invalidates_panes() {
    let mut window = Window::new();
    window.state.palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::LiquidGlass);
    let painted = Cell::new(0);
    let paint_panel = |p: crate::theme::Palette| {
        let painted = &painted;
        move |ui: &mut Ui| {
            show(ui, Pane::Sidebar, VIEW, |ui| {
                painted.set(painted.get() + 1);
                let _ = widgets::TextButton::new(widgets::ButtonKind::Primary, "Send").show(ui, &p);
                let mut flag = true;
                let _ = widgets::toggle_switch(ui, &p, &mut flag, "Glass");
                widgets::paint_meter(
                    ui,
                    &p,
                    Rect::from_min_size(pos2(10.0, 80.0), vec2(120.0, 8.0)),
                    0.65,
                    p.accent_bright,
                );
                0.0
            });
        }
    };

    // Steady frames MUST retain all glass meshes without repainting.
    for kind in [crate::theme::ThemeKind::VistaAero, crate::theme::ThemeKind::LiquidGlass] {
        let glass_p = crate::theme::Palette::for_theme(kind);
        window.state.palette = glass_p;
        window.settle(paint_panel(glass_p));
        painted.set(0);
        window.frame(Vec::new(), paint_panel(glass_p));
        assert_eq!(painted.get(), 0, "{kind:?} controls must remain retained");
    }

    // Switching glass style (VistaAero -> LiquidGlass), even if surface colors matched, invalidates Look.
    let mut switched_style = crate::theme::Palette::for_theme(crate::theme::ThemeKind::VistaAero);
    window.state.palette = switched_style;
    window.settle(paint_panel(switched_style));
    painted.set(0);
    switched_style.glass = Some(crate::theme::GlassMaterial::liquid_glass());
    window.state.palette = switched_style;
    window.frame(Vec::new(), paint_panel(switched_style));
    assert_eq!(painted.get(), 1, "switching glass style must invalidate retained panes");

    // Switching from glass to flat (even if surface colors matched) invalidates Look.
    let mut flat_same_colors = switched_style;
    flat_same_colors.glass = None;
    window.state.palette = flat_same_colors;
    painted.set(0);
    window.frame(Vec::new(), paint_panel(flat_same_colors));
    assert_eq!(painted.get(), 1, "toggling glass material must invalidate retained panes");

    // Catppuccin and a plugin theme with the same surfaces and text have other colors for code.
    for catppuccin in [true, false] {
        window.settle(paint_panel(flat_same_colors));
        painted.set(0);
        flat_same_colors.catppuccin = catppuccin;
        window.state.palette = flat_same_colors;
        window.frame(Vec::new(), paint_panel(flat_same_colors));
        assert_eq!(painted.get(), 1, "catppuccin = {catppuccin} must invalidate retained panes");
    }
    // Gruvbox and a plugin theme with the same surfaces and text have other colors for code.
    for gruvbox in [true, false] {
        window.settle(paint_panel(flat_same_colors));
        painted.set(0);
        flat_same_colors.gruvbox = gruvbox;
        window.state.palette = flat_same_colors;
        window.frame(Vec::new(), paint_panel(flat_same_colors));
        assert_eq!(painted.get(), 1, "gruvbox = {gruvbox} must invalidate retained panes");
    }

    // Switching terminal_theme (with app palette unchanged) must invalidate retained panes.
    window.settle(paint_panel(flat_same_colors));
    painted.set(0);
    window.state.config.terminal_theme = crate::config::TerminalTheme::TokyoNight;
    window.frame(Vec::new(), paint_panel(flat_same_colors));
    assert_eq!(painted.get(), 1, "changing terminal_theme must invalidate retained panes");

    // Another way to color code (even if surface colors matched) invalidates Look.
    window.settle(paint_panel(flat_same_colors));
    painted.set(0);
    let own_code_colors = crate::theme::Palette { tokyo_night: true, ..flat_same_colors };
    window.state.palette = own_code_colors;
    window.frame(Vec::new(), paint_panel(own_code_colors));
    assert_eq!(painted.get(), 1, "other code colors must invalidate retained panes");
}

#[test]
fn floating_scrollbar_does_not_flicker_after_retained_frames_and_collapses_on_exit() {
    let mut window = Window::new();
    crate::theme::apply_theme_resolved(
        &window.ctx,
        crate::theme::ThemeKind::HexuDark,
        true,
        &Default::default(),
    );
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("retained_bar")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.allocate_exact_size(vec2(100.0, 2000.0), Sense::hover());
                });
            0.0
        });
    };
    let bar_width = |w: &Window| -> f32 {
        w.rects
            .iter()
            .filter(|r| r.right() > VIEW.right() - 16.0 && r.height() > 20.0 && r.width() <= 14.0)
            .map(Rect::width)
            .last()
            .expect("floating scrollbar handle")
    };

    window.settle(body);
    assert!((bar_width(&window) - 2.0).abs() < 0.1, "idle bar is thin");

    // Hover the left edge of the expanded scrollbar (`VIEW.right() - 3.0 - 10.0 = 387.0`).
    let on_edge = pos2(VIEW.right() - 13.0, 120.0);
    window.frame(vec![Event::PointerMoved(on_edge)], body);
    assert!((bar_width(&window) - 10.0).abs() < 0.1, "hovered bar expands on first frame");

    // Retain the pane for several frames while unrelated frames tick `cumulative_frame_nr`.
    for _ in 0..4 {
        window.frame(Vec::new(), body);
        assert!((bar_width(&window) - 10.0).abs() < 0.1);
    }

    // Repainting the retained pane while still hovered must NOT flash back to 2 px.
    window.changes.pane(Pane::Sidebar);
    window.frame(Vec::new(), body);
    assert!((bar_width(&window) - 10.0).abs() < 0.1, "hovered bar must stay expanded on repaint");

    // Leaving the scrollbar must schedule a follow-up frame and collapse back to 2 px.
    window.frame(vec![Event::PointerMoved(pos2(VIEW.right() - 20.0, 120.0))], body);
    assert_eq!(window.delay, Duration::ZERO, "leaving scrollbar requests settle frame");
    window.frame(Vec::new(), body);
    assert!((bar_width(&window) - 2.0).abs() < 0.1, "bar collapses after pointer leaves");
}

#[test]
fn a_picture_is_made_again_for_another_scale_atlas_or_place_to_store() {
    let ctx = Window::new().ctx;
    let around = Surroundings {
        clip: VIEW,
        down: 0.0,
        scale: 1.0,
        atlas: (0, [64, 64]),
        options: ctx.tessellation_options(|options| *options),
    };
    let picture = Rc::new(Picture {
        pieces: Vec::new(),
        folded: OnceCell::new(),
        static_cb: OnceCell::new(),
        shows: Cell::new(0),
    });
    let made = Made { pass: 0, shapes: vec![nothing()], parts: Vec::new(), around, picture };
    let is_same = |around: Surroundings| made.is_from(&[nothing()], &[], &around);
    assert!(is_same(around));
    assert!(!is_same(Surroundings { clip: VIEW.expand(1.0), ..around }));
    assert!(!is_same(Surroundings { down: 8.0, ..around }));
    assert!(!is_same(Surroundings { scale: 1.25, ..around }));
    assert!(!is_same(Surroundings { atlas: (1, [64, 64]), ..around }));
    assert!(!is_same(Surroundings { atlas: (0, [64, 128]), ..around }));
    let options = egui::epaint::TessellationOptions { feathering: !around.options.feathering, ..around.options };
    assert!(!is_same(Surroundings { options, ..around }));
    let moved = ClippedShape { transform_after_tessellation: TSTransform::from_translation(vec2(1.0, 0.0)), ..nothing() };
    assert!(!made.is_from(&[moved], &[], &around));
}

#[test]
fn texts_are_the_same_only_when_nothing_about_them_differs() {
    let window = Window::new();
    let mut galleys = Vec::new();
    let mut out = window.ctx.run_ui(RawInput::default(), |ui| {
        let lay_out = |text: &str| ui.painter().layout_no_wrap(text.into(), egui::FontId::default(), Color32::WHITE);
        galleys = ["one", "two"].map(lay_out).into();
    });
    out.textures_delta.clear();
    let text = TextShape::new(pos2(1.0, 2.0), Arc::clone(&galleys[0]), Color32::WHITE);
    let is_same = |other: TextShape| is_same_shape(&Shape::Text(text.clone()), &Shape::Text(other));
    assert!(is_same(text.clone()));
    assert!(is_same(TextShape { galley: Arc::new((*galleys[0]).clone()), ..text.clone() }));
    for (what, other) in [
        ("galley", TextShape { galley: Arc::clone(&galleys[1]), ..text.clone() }),
        ("pos", TextShape { pos: pos2(1.0, 3.0), ..text.clone() }),
        ("underline", TextShape { underline: egui::Stroke::new(1.0, Color32::RED), ..text.clone() }),
        ("fallback color", TextShape { fallback_color: Color32::RED, ..text.clone() }),
        ("color", TextShape { override_text_color: Some(Color32::RED), ..text.clone() }),
        ("opacity", TextShape { opacity_factor: 0.5, ..text.clone() }),
        ("angle", TextShape { angle: 0.5, ..text.clone() }),
    ] {
        assert!(!is_same(other), "another {what}");
    }
}

#[test]
fn a_repeated_pass_paints_only_the_part_that_asked_for_it() {
    let mut window = Window::new();
    let (painted, asks) = ([Cell::new(0), Cell::new(0)], Cell::new(""));
    let ask = |ui: &Ui, who: &str| {
        if asks.get() == who && ui.ctx().current_pass_index() == 0 {
            ui.ctx().request_discard("a test");
        }
    };
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |_| {
            painted[0].set(painted[0].get() + 1);
            0.0
        });
        show(ui, Pane::Conversation, VIEW, |ui| {
            painted[1].set(painted[1].get() + 1);
            row(ui, row_part("asks"), |ui| {
                ask(ui, "a row");
                0.0
            });
            0.0
        });
        ask(ui, "the window");
    };
    window.settle(body);
    for (who, events, expected) in [
        ("nobody", Vec::new(), [1, 1]),
        ("a row", Vec::new(), [1, 2]),
        ("the window", Vec::new(), [2, 2]),
        ("a row", vec![Event::Copy], [2, 2]),
    ] {
        asks.set(who);
        painted.iter().for_each(|count| count.set(0));
        changed();
        window.frame(events, body);
        assert_eq!(painted.each_ref().map(Cell::get), expected, "{who} asked");
        asks.set("");
        window.settle(body);
    }
}

#[test]
fn a_picture_that_is_taken_over_goes_on_with_the_newest_that_moves() {
    let mut window = Window::new();
    let look = Cell::new("first");
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            row(ui, row_part("spins"), |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(100.0, 20.0), Sense::hover());
                let text = look.get();
                moving(ui.painter(), rect, 0.0, move |painter, _| {
                    painter.text(rect.min, egui::Align2::LEFT_TOP, text, egui::FontId::default(), Color32::WHITE);
                });
                write(ui, rect.left_bottom(), "still");
                1.0
            });
            0.0
        });
    };
    window.settle(body);
    look.set("second");
    take_counts();
    changed();
    window.frame(Vec::new(), body);
    let counts = take_counts();
    assert_eq!(counts.get("pictures taken over"), Some(&2), "the row and the panel");
    window.frame(Vec::new(), body);
    assert_eq!(take_counts().get("Sidebar painted"), None, "it is kept");
    assert!(window.top_of("second").is_some() && window.top_of("first").is_none());
    assert!(window.top_of("still").is_some());
}

#[test]
fn a_fading_fill_takes_over_only_the_picture_of_the_same_one() {
    let mut window = Window::new();
    let (since, color) = (Cell::new(0.0), Cell::new(Color32::RED));
    let body = |ui: &mut Ui| {
        show(ui, Pane::Sidebar, VIEW, |ui| {
            row(ui, row_part("fades"), |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(100.0, 20.0), Sense::hover());
                fading(ui.painter(), rect, CornerRadius::ZERO, color.get(), since.get());
                write(ui, rect.min, "row");
                1.0
            });
            0.0
        });
    };
    motion::tick(0.0, true);
    window.settle(body);
    let mut frame = |ago, fill| {
        // Nothing is stored when every frame has to paint everything.
        window.frame(Vec::new(), body);
        since.set(motion::now() - ago);
        color.set(fill);
        take_counts();
        changed();
        window.frame(Vec::new(), body);
        (take_counts().get("pictures taken over").copied().unwrap_or(0), window.fills.first().copied())
    };
    let (_, first) = frame(0.0, Color32::RED);
    assert!(first.is_some_and(|fill| fill.r() > 0));
    assert_eq!(frame(0.0, Color32::RED), (2, first), "the row and the panel");
    let (taken, blue) = frame(0.0, Color32::BLUE);
    assert!(taken == 0 && blue.is_some_and(|fill| fill.b() > 0), "another color");
    // Pictures are made without one that is over.
    assert_eq!(frame(1.0, Color32::RED), (0, None), "it is over");
    assert_eq!(frame(0.0, Color32::RED), (0, first), "the pointer left again");
}

#[test]
fn coalesce_cpu_meshes_merges_disjoint_and_keeps_overlapping_order() {
    let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 400.0));
    let rect_prim = |tex: TextureId, rects: &[Rect]| {
        let mut mesh = egui::Mesh::with_texture(tex);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        for &r in rects {
            mesh.add_rect_with_uv(r, uv, Color32::WHITE);
        }
        egui::ClippedPrimitive { clip_rect: clip, primitive: Primitive::Mesh(mesh) }
    };
    let mut input = Vec::new();
    for row in 0..6 {
        let y = row as f32 * 40.0;
        input.push(rect_prim(TextureId::Managed(0), &[Rect::from_min_max(pos2(0.0, y), pos2(300.0, y + 36.0))]));
        input.push(rect_prim(TextureId::Managed(1), &[Rect::from_min_max(pos2(8.0, y + 10.0), pos2(24.0, y + 26.0))]));
        input.push(rect_prim(TextureId::Managed(0), &[
            Rect::from_min_max(pos2(36.0, y + 8.0), pos2(280.0, y + 28.0)),
            Rect::from_min_max(pos2(0.0, y + 34.0), pos2(300.0, y + 36.0)),
        ]));
    }
    let coalesced = super::coalesce_cpu_meshes(input);
    assert_eq!(coalesced.len(), 2, "6 interleaved cards should coalesce to 2 meshes");

    let mut with_overlap = coalesced;
    with_overlap.push(rect_prim(TextureId::Managed(0), &[Rect::from_min_max(pos2(12.0, 12.0), pos2(22.0, 22.0))]));
    let kept = super::coalesce_cpu_meshes(with_overlap);
    assert_eq!(kept.len(), 3, "overlapping badge must remain in a 3rd mesh after icons");
}

#[test]
fn pane_chrome_and_titlebar_retain_and_invalidate_on_key_change() {
    let mut window = Window::new();
    let chrome_paints = Cell::new(0);
    let titlebar_paints = Cell::new(0);
    let chrome_key = Cell::new(1u64);
    let titlebar_key = Cell::new(1u64);
    let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 32.0));
    let rail = Rect::from_min_size(pos2(0.0, 32.0), vec2(400.0, 36.0));
    let body = |ui: &mut Ui| {
        show_with_key(ui, Pane::Titlebar, titlebar_key.get(), bar, |ui| {
            titlebar_paints.set(titlebar_paints.get() + 1);
            write(ui, pos2(12.0, 8.0), "Title");
            0.0
        });
        show_with_key(ui, Pane::Chrome, chrome_key.get(), rail, |ui| {
            chrome_paints.set(chrome_paints.get() + 1);
            write(ui, pos2(12.0, 40.0), "Tabs");
            0.0
        });
    };
    window.settle(body);
    let (c0, t0) = (chrome_paints.get(), titlebar_paints.get());
    for _ in 0..4 {
        window.frame(Vec::new(), body);
    }
    assert_eq!(chrome_paints.get(), c0, "Pane::Chrome must stay retained on idle frames");
    assert_eq!(titlebar_paints.get(), t0, "Pane::Titlebar must stay retained on idle frames");

    chrome_key.set(2);
    window.frame(Vec::new(), body);
    assert_eq!(chrome_paints.get(), c0 + 1, "changing Chrome key must repaint Chrome");
    assert_eq!(titlebar_paints.get(), t0, "changing Chrome key must not repaint Titlebar");

    titlebar_key.set(2);
    window.frame(Vec::new(), body);
    assert_eq!(titlebar_paints.get(), t0 + 1, "changing Titlebar key must repaint Titlebar");
}

#[test]
fn sliding_dock_retains_across_horizontal_slide_and_repaints_on_key_change() {
    let mut window = Window::new();
    let paints = Cell::new(0);
    let key = Cell::new(1u64);
    let visible = Cell::new(200.0_f32);
    let body = |ui: &mut Ui| {
        let vis = visible.get();
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(vis, 300.0));
        let shifted = Rect::from_min_max(pos2(vis - 200.0, 0.0), pos2(vis, 300.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(shifted));
        child.shrink_clip_rect(clip);
        show_sliding(&mut child, Pane::Sidebar, key.get(), shifted, |ui| {
            paints.set(paints.get() + 1);
            ui.painter().rect_filled(shifted, 0, Color32::DARK_GRAY);
            write(ui, shifted.min + vec2(12.0, 12.0), "Sidebar");
            0.0
        });
    };
    window.settle(body);
    let settled = paints.get();
    // Slide out from 200 -> 140 -> 80 -> 20 and back to 120 without repainting.
    for w in [140.0, 80.0, 20.0, 120.0] {
        visible.set(w);
        window.frame(Vec::new(), body);
    }
    assert_eq!(paints.get(), settled, "sliding dock must stay retained across whole-pixel slide");

    // Key change (e.g. Zen flying controls toggle) must repaint once.
    key.set(2);
    window.frame(Vec::new(), body);
    assert_eq!(paints.get(), settled + 1, "sliding dock must repaint when key changes");
}

#[test]
fn row_with_contained_shapes_retains_when_horizontal_clip_widens() {
    let mut window = Window::new();
    let paints = Cell::new(0);
    let clip_right = Cell::new(300.0_f32);
    let moving = Cell::new(false);
    let body = |ui: &mut Ui| {
        if moving.get() {
            motion::keep_moving();
        }
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(clip_right.get(), 300.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(40.0, 20.0), vec2(120.0, 60.0))));
        child.set_clip_rect(clip);
        text_row(&mut child, row_part("centered_row"), 30.0, &paints, "Hello");
    };
    window.settle(body);
    let settled = paints.get();
    moving.set(true);
    for right in [320.0, 360.0, 400.0] {
        clip_right.set(right);
        window.frame(Vec::new(), body);
    }
    assert_eq!(paints.get(), settled, "row strictly inside both clips must stay retained while moving");
    moving.set(false);
    window.frame(Vec::new(), body);
    assert_eq!(paints.get(), settled + 1, "row must repaint once at rest with exact clip");
}
