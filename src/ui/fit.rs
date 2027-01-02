//! A double-click on the edge of a panel makes it as wide as the texts in view need, like the edge of
//! a spreadsheet column. The code that paints a text tells through [`lacks`] how much room it is
//! short of. Nothing is measured in other frames.

use super::widgets::{cached_no_wrap_galley, paint_truncated_text};
use egui::{Color32, FontId, InnerResponse, Painter, Panel, Rangef, Ui};
use std::cell::Cell;

/// What a panel that grows leaves to the page beside it.
const BESIDE: f32 = 360.0;
/// How many frames measure. Rows can show more at another width, and then need more room.
const FRAMES: u8 = 3;

thread_local! {
    /// The most that a text is short of, below zero if each has room to spare. `None` while nothing
    /// is measured.
    static LACK: Cell<Option<f32>> = const { Cell::new(None) };
}

/// The width of a panel in the next frame, and how many frames measure from then on.
#[derive(Clone, Copy, Default)]
struct Step {
    width: f32,
    frames: u8,
}

/// A panel that is resized by its edge.
pub struct FitPanel<'a> {
    /// The salt that `panel` was made with.
    pub id: &'a str,
    pub panel: Panel,
    pub widths: Rangef,
}

#[derive(Clone, Copy)]
pub(super) enum DockEdge {
    Left,
    Right,
}

impl DockEdge {
    fn slide(self, available: egui::Rect, width: f32, visibility: f32) -> (egui::Rect, egui::Rect) {
        let visible = (width * visibility.clamp(0.0, 1.0)).round();
        let mut clip = available;
        let mut shifted = available;
        match self {
            Self::Left => {
                clip.max.x = available.left() + visible;
                shifted.min.x = clip.right() - width;
                shifted.max.x = clip.right();
            }
            Self::Right => {
                clip.min.x = available.right() - visible;
                shifted.min.x = clip.left();
                shifted.max.x = clip.left() + width;
            }
        }
        (shifted, clip)
    }
}

/// Saves and restores [`LACK`] so nested [`FitPanel`]s or panics never corrupt an outer measurement.
struct LackGuard(Option<f32>);

impl LackGuard {
    fn begin(measure: bool) -> Self {
        let prev = LACK.replace(measure.then_some(f32::NEG_INFINITY));
        Self(prev)
    }

    fn finish(self) -> Option<f32> {
        let current = LACK.replace(self.0);
        std::mem::forget(self);
        current
    }
}

impl Drop for LackGuard {
    fn drop(&mut self) {
        LACK.set(self.0);
    }
}

impl FitPanel<'_> {
    pub(super) fn show_dock<R>(
        mut self,
        ui: &mut Ui,
        edge: DockEdge,
        default_width: f32,
        frame: egui::Frame,
        visibility: f32,
        content: impl FnOnce(&mut Ui) -> R,
    ) -> egui::Rect {
        if visibility >= 1.0 {
            self.widths.min = self.widths.min.min(ui.available_width().max(0.0));
            return self.show(ui, content).response.rect;
        }

        let available = ui.available_rect_before_wrap();
        let scope = ui.scope_id();
        let min_w = self.widths.min.min(self.widths.max);
        // A narrow window can leave less than the minimum width at rest. Keep that width
        // as the other dock slides away and frees room.
        let width = egui::containers::panel::PanelState::load(ui.ctx(), scope.with(self.id))
            .map_or(default_width.clamp(min_w, self.widths.max), |panel| panel.size().x)
            .min(self.widths.max)
            .min(available.width().max(0.0))
            .max(0.0)
            .round();
        let (shifted, clip) = edge.slide(available, width, visibility);
        let kind = match edge {
            DockEdge::Left => egui::UiKind::LeftPanel,
            DockEdge::Right => egui::UiKind::RightPanel,
        };
        let mut dock = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(scope.with(self.id))
                .ui_stack_info(egui::UiStackInfo::new(kind))
                .max_rect(shifted)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        dock.expand_to_include_rect(shifted);
        dock.shrink_clip_rect(clip);
        frame.show(&mut dock, |ui| {
            ui.set_min_size(ui.max_rect().size());
            content(ui);
        });

        // Advance the parent by the visible strip. The dock itself still lays out at full width.
        let space = match edge {
            DockEdge::Left => Panel::left("zen_left_space"),
            DockEdge::Right => Panel::right("zen_right_space"),
        };
        space
            .resizable(false)
            .exact_size(clip.width())
            .frame(egui::Frame::NONE)
            .show_separator_line(false)
            .show(ui, |_| {});
        clip
    }

    pub fn show<R>(self, ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
        let Self { id, panel, widths } = self;
        let widths = Rangef::new(widths.min.min(widths.max), widths.max);
        let id = ui.scope_id().with(id);
        let key = id.with("fit");
        let step = ui.data_mut(|d| d.remove_temp::<Step>(key));
        // egui has no public name for the edge.
        let is_asked = ui.read_response(id.with("__resize")).is_some_and(|edge| edge.double_clicked());
        let frames = if is_asked { FRAMES } else { step.map_or(0, |step| step.frames) };
        let room = ui.available_width();

        let guard = LackGuard::begin(frames > 0);
        // egui keeps the width that a panel was held at.
        let held = step.map_or(widths, |step| Rangef::point(step.width));
        let shown = panel.resizable(true).size_range(held).show(ui, content);
        let Some(lack) = guard.finish().filter(|lack| lack.is_finite()) else {
            return shown;
        };

        let width = shown.response.rect.width();
        let most = widths.max.min((room - BESIDE).max(width)).max(widths.min);
        let fitted = (width + lack).ceil().clamp(widths.min, most);
        // Only the first frame makes it narrower, so that it cannot go back and forth.
        if fitted > width || is_asked && fitted < width {
            ui.data_mut(|d| d.insert_temp(key, Step { width: fitted, frames: frames - 1 }));
            ui.ctx().request_repaint();
        }
        shown
    }
}

/// Tells how much wider the panel has to be for a text, or by a number below zero, how much narrower
/// it can be. `lack` runs only while a panel is measured, and gets a function for the width of a text.
pub fn lacks(painter: &Painter, lack: impl FnOnce(&dyn Fn(&str, &FontId) -> f32) -> f32) {
    if let Some(most) = LACK.get() {
        let width = |text: &str, font: &FontId| {
            cached_no_wrap_galley(painter, text, font.clone(), Color32::PLACEHOLDER).size().x
        };
        LACK.set(Some(most.max(lack(&width))));
    }
}

/// [`paint_truncated_text`] for a text that the panel makes room for.
pub fn paint_text(
    painter: &Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    lacks(painter, |width| width(text, &font) - max_width);
    paint_truncated_text(painter, left_x, center_y, max_width, text, font, color)
}

#[cfg(test)]
mod tests {
    use crate::protocol::AgentSnapshot;
    use crate::state::{AgentEntry, AppState, ExplorerTab};
    use crate::ui::render_app;
    use crate::ui::tests::test_ctx_and_state;
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Vec2};

    struct Window {
        ctx: egui::Context,
        state: AppState,
        time: f64,
    }

    impl Window {
        /// Two agents with the titles `titles`, and the panels at the sides.
        fn new(titles: [&str; 2]) -> Self {
            let (ctx, mut state) = test_ctx_and_state();
            crate::theme::apply_theme(&ctx, crate::theme::ThemeKind::PaseoDark, &fastframe_text::detect());
            state.config.animate_interface = false;
            state.agents.clear();
            state.open_tabs.clear();
            for (i, title) in titles.into_iter().enumerate() {
                let snapshot = AgentSnapshot {
                    id: format!("agent-{i}"),
                    provider: "claude".into(),
                    cwd: "/tmp/repo".into(),
                    title: Some(title.into()),
                    ..Default::default()
                };
                state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
                state.open_tabs.push(format!("agent-{i}"));
            }
            state.rebuild_sorted_agents();
            state.select_agent("agent-0".into());
            state.show_left_sidebar = true;
            let mut window = Self { ctx, state, time: 1.0 };
            window.frames(5);
            window
        }

        fn frame(&mut self, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
            self.time += 0.02;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 820.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut out = self.ctx.run_ui(input, |ui| render_app(ui, &mut self.state));
            out.textures_delta.clear();
            out.shapes
        }

        fn frames(&mut self, count: usize) {
            for _ in 0..count {
                self.frame(Vec::new());
            }
        }

        fn click(&mut self, x: f32, times: usize) {
            // An earlier click is long over.
            self.time += 5.0;
            let pos = Pos2::new(x, 400.0);
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false].repeat(times) {
                let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
                self.frame(vec![Event::PointerButton { pos, button, pressed, modifiers }]);
            }
            self.frame(vec![Event::PointerMoved(Pos2::new(800.0, 400.0))]);
            self.frames(6);
        }

        /// Whether `text` is in the window at `x`, and whether it is cut.
        fn is_cut(&mut self, text: &str, x: std::ops::Range<f32>) -> Option<bool> {
            // Titles that are cut still know their whole text or start with the same words.
            let start: String = text.chars().take(8).collect();
            let top = crate::ui::titlebar::top_offset(&self.state);
            self.frame(Vec::new()).iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if t.pos.y >= top && x.contains(&t.pos.x) && t.galley.text().starts_with(&start) =>
                {
                    Some(t.galley.elided || t.galley.text() != text)
                }
                _ => None,
            })
        }

        fn inset(&self) -> f32 {
            if crate::ui::titlebar::is_active(&self.state) {
                crate::ui::titlebar::RESIZE_BORDER
            } else {
                0.0
            }
        }
    }

    #[test]
    fn zen_docks_slide_at_full_content_width_and_release_space_to_the_page() {
        use super::{DockEdge, FitPanel};
        use crate::motion::ZenPanels;
        use egui::{Frame, Panel, Rangef};

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(520.0, 800.0));
        let mut panels = ZenPanels::default();
        let mut left_before = 241.0;
        let mut right_before = screen.right() - 281.0;
        for frame in 0..=120 {
            panels.update(f64::from(frame) / 100.0, frame > 0, true);
            let visibility = panels.visibility();
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run_ui(input, |ui| {
                let mut show = |edge, panel: Panel, id, width| {
                    if visibility > 0.0 {
                        let panel = panel.default_size(width).frame(Frame::NONE).show_separator_line(false);
                        let min = match edge {
                            DockEdge::Left => 80.0,
                            DockEdge::Right => 300.0,
                        };
                        FitPanel { id, panel, widths: Rangef::new(min, 500.0) }
                            .show_dock(ui, edge, 200.0, Frame::NONE, visibility, |dock| {
                                dock.set_min_width(width);
                                if visibility == 1.0 {
                                    return;
                                }
                                let rect = dock.max_rect();
                                assert_eq!(rect.width(), width);
                                let visible = (width * visibility).round();
                                match edge {
                                    DockEdge::Left => assert_eq!(rect.left(), visible - width),
                                    DockEdge::Right => assert_eq!(rect.right(), screen.right() + width - visible),
                                }
                                assert_eq!(dock.clip_rect().intersect(rect).width(), visible);
                            });
                    }
                };
                show(DockEdge::Left, Panel::left("test_left"), "test_left", 240.0);
                show(DockEdge::Right, Panel::right("test_right"), "test_right", 280.0);
                let page = ui.available_rect_before_wrap();
                assert_eq!(page.left(), (240.0 * visibility).round());
                assert_eq!(page.right(), screen.right() - (280.0 * visibility).round());
                assert!(page.left() <= left_before && page.right() >= right_before);
                if frame == 54 {
                    assert_eq!(page.x_range(), Rangef::new(120.0, 380.0));
                }
                left_before = page.left();
                right_before = page.right();
            }).drop_without_applying_deltas();
        }
        assert_eq!(left_before, screen.left());
        assert_eq!(right_before, screen.right());
    }

    const LONG: &str = "Rewrite the importer so that it keeps the order of rows";

    #[test]
    fn a_double_click_on_its_edge_fits_the_sidebar_to_its_titles() {
        let mut window = Window::new([LONG, "Short"]);
        let inset = window.inset();
        let before = window.state.left_sidebar_width;
        assert_eq!(window.is_cut(LONG, inset..inset + before), Some(true));

        window.click(inset + before, 1);
        assert_eq!(window.state.left_sidebar_width, before, "one click changes nothing");

        window.click(inset + before, 2);
        let fitted = window.state.left_sidebar_width;
        assert!(fitted > before && fitted < 600.0, "{fitted}");
        assert_eq!(window.is_cut(LONG, inset..inset + fitted), Some(false));

        window.click(inset + fitted, 2);
        assert_eq!(window.state.left_sidebar_width, fitted, "it fits already");

        window.state.agents.get_mut("agent-0").unwrap().snapshot.title = Some("Brief".into());
        window.state.sidebar_tree.mark_dirty();
        window.state.changes.everything();
        window.frames(3);
        assert_eq!(window.state.left_sidebar_width, fitted, "only a double-click fits it");
        window.click(inset + fitted, 2);
        assert_eq!(window.state.left_sidebar_width, 220.0, "short titles need the least width");
    }

    #[test]
    fn a_double_click_on_their_edge_fits_the_tabs_on_the_left() {
        let mut window = Window::new([LONG, "Short"]);
        let inset = window.inset();
        window.state.config.tabs_on_left = true;
        window.state.show_left_sidebar = false;
        window.frames(5);
        assert_eq!(window.is_cut(LONG, inset..inset + 240.0), Some(true));
        window.click(inset + 240.0, 2);
        assert_eq!(window.is_cut(LONG, inset..inset + 240.0), Some(false));
    }

    #[test]
    fn a_double_click_on_its_edge_fits_the_explorer() {
        let mut window = Window::new(["One", "Two"]);
        let inset = window.inset();
        let diff = |line: &str| {
            vec![
                serde_json::from_value(serde_json::json!({
                    "path": "src/alpha.rs", "additions": 1, "deletions": 0,
                    "hunks": [{
                        "oldStart": 1, "newStart": 1, "header": "@@ -1,0 +1,1 @@",
                        "lines": [{ "type": "add", "content": line }]
                    }]
                }))
                .unwrap(),
            ]
        };
        let line = "let total = rows.iter().map(|row| row.price * row.count).sum::<f64>();";
        window.state.show_right_explorer = true;
        window.state.explorer.active_tab = ExplorerTab::Changes;
        window.state.explorer.diff_loaded = true;
        window.state.explorer.diff_files = diff(line);
        window.state.explorer.diff_version = 1;
        crate::diff_cache::with_explorer_state(crate::ui::explorer::view_id(), |view| {
            view.changes_layout = crate::diff_cache::ChangesLayout::Diff;
        });
        window.frames(5);
        let before = window.state.right_explorer_width;
        let rows = |window: &mut Window| {
            window.frame(Vec::new()).iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == line => Some(t.galley.rows.len()),
                _ => None,
            })
        };
        assert!(rows(&mut window).is_some_and(|rows| rows > 1), "the line is wrapped");

        window.click(1600.0 - inset - before, 2);
        let fitted = window.state.right_explorer_width;
        assert!(fitted > before, "{fitted}");
        assert_eq!(rows(&mut window), Some(1));

        window.state.explorer.diff_files = diff(&line.repeat(9));
        window.state.explorer.diff_version = 2;
        window.state.changes.everything();
        window.frames(3);
        window.click(1600.0 - inset - fitted, 2);
        let client_width = 1600.0 - 2.0 * inset;
        let page = client_width - window.state.left_sidebar_width - window.state.right_explorer_width;
        assert!((page - super::BESIDE).abs() <= 1.0, "the page keeps its room: {page}");
    }

    #[test]
    fn nested_lack_guard_preserves_outer_measurement_and_recovers_from_drop() {
        let outer = super::LackGuard::begin(true);
        super::LACK.set(Some(42.0));
        {
            let inner = super::LackGuard::begin(false);
            assert_eq!(super::LACK.get(), None);
            assert_eq!(inner.finish(), None);
        }
        assert_eq!(super::LACK.get(), Some(42.0));
        {
            let _dropped = super::LackGuard::begin(true);
            super::LACK.set(Some(99.0));
        }
        assert_eq!(super::LACK.get(), Some(42.0));
        assert_eq!(outer.finish(), Some(42.0));
        assert_eq!(super::LACK.get(), None);
    }

    #[test]
    fn fit_panel_handles_inverted_width_ranges_without_panicking() {
        use super::{DockEdge, FitPanel};
        use egui::{Frame, Panel, Rangef};

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(60.0, 200.0));
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        ctx.run_ui(input, |ui| {
            let panel = Panel::left("inverted_dock").frame(Frame::NONE).show_separator_line(false);
            let rect = FitPanel {
                id: "inverted_dock",
                panel,
                widths: Rangef::new(220.0, 120.0),
            }
            .show_dock(ui, DockEdge::Left, 180.0, Frame::NONE, 0.5, |_| {});
            assert!(rect.width() >= 0.0 && rect.width() <= screen.width());

            let panel2 = Panel::right("inverted_show").frame(Frame::NONE).show_separator_line(false);
            let shown = FitPanel {
                id: "inverted_show",
                panel: panel2,
                widths: Rangef::new(220.0, 120.0),
            }
            .show(ui, |_| {});
            assert!(shown.response.rect.width() >= 0.0);
        })
        .drop_without_applying_deltas();
    }
}
