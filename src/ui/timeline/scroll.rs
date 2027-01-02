use crate::icons::Icon;
use crate::session::kept_scroll;
use crate::state::{TimelineRow, TimelineRowKind};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ScrollKey, cached_no_wrap_galley, hover_fill, paint_icon, paint_truncated_text, row_galley_top,
    tooltip,
};
use crate::{flow, motion};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cell::Cell;

/// Keeps what is in view in place. Rows out of sight get their real height when they come near the
/// view, or change while nobody sees them.
pub(super) struct Anchor {
    /// First visible row ID and its Y offset from list start.
    before: Option<(u64, f32)>,
    /// Where its top is now.
    top: Cell<Option<f32>>,
    pub(super) rows_top: Cell<f32>,
    /// Where the scrolled content starts.
    pub(super) content_top: Cell<f32>,
    /// Rows out of sight are measured aside, and get their height in the next pass.
    pub(super) aside: Cell<bool>,
    /// By how much those above the view are taller then.
    pub(super) later: Cell<f32>,
    /// A key or a click moves the list to a place fixed before, so rows keep their heights.
    pub(super) glides: bool,
}

impl Anchor {
    pub(super) fn of(ui: &Ui, list: egui::Id) -> Self {
        let before = ui.data(|d| d.get_temp(list.with("anchor")));
        let [rows_top, content_top, later] = [0.0; 3].map(Cell::new);
        let key = ScrollKey::pending(ui.ctx());
        if matches!(key, Some(ScrollKey::Line(_) | ScrollKey::Page(_))) {
            Self::glide(ui, list);
        }
        let until = ui.data(|d| d.get_temp::<f64>(list.with("glides_until")));
        let glides = key.is_some() || until.is_some_and(|until| ui.input(|i| i.time) <= until);
        Self { before, top: Cell::new(None), rows_top, content_top, aside: Cell::new(false), later, glides }
    }

    /// Notes that the list starts to scroll with an animation.
    pub(super) fn glide(ui: &Ui, list: egui::Id) {
        let longest = f64::from(ui.style().scroll_animation.duration.max);
        let until = ui.input(|i| i.time) + longest;
        ui.data_mut(|d| d.insert_temp(list.with("glides_until"), until));
    }

    pub(super) fn note(&self, row: u64, top: f32) {
        if self.before.is_some_and(|(id, _)| id == row) {
            self.top.set(Some(top));
        }
    }

    /// Scrolls back to where a click opened or closed a row. The end that the view followed is
    /// somewhere else since.
    pub(super) fn stay(&self, ui: &Ui, list: egui::Id, scroll: &egui::scroll_area::ScrollAreaOutput<()>) {
        let offset = scroll.inner_rect.top() - self.content_top.get();
        if (scroll.state.clamped_offset().y - offset).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(list.with("offset"), offset.max(0.0)));
            ui.ctx().request_discard("a row opened at the end");
        }
    }

    /// Scrolls by what the rows above the view have grown, unless it is not `steady`. A view that
    /// `follows` the end is there already.
    pub(super) fn hold(
        &self,
        ui: &Ui,
        list: egui::Id,
        scroll: &egui::scroll_area::ScrollAreaOutput<()>,
        first: Option<(u64, f32)>,
        steady: bool,
        follows: bool,
    ) {
        if let Some(((_, before), top)) = self.before.zip(self.top.get()).filter(|_| steady) {
            let grown = top - self.rows_top.get() - before;
            if grown.abs() > 0.5 {
                flow::grown_above(list, grown);
                if !follows {
                    let offset = (scroll.state.clamped_offset().y + grown).max(0.0);
                    ui.data_mut(|d| d.insert_temp(list.with("offset"), offset));
                }
                ui.ctx().request_discard("rows above the view changed their height");
            }
        }
        let id = list.with("anchor");
        ui.data_mut(|d| match first {
            Some((row, top)) => {
                d.insert_temp(id, (row, top - self.rows_top.get() + self.later.get()));
            }
            None => d.remove::<(u64, f32)>(id),
        });
    }

    /// Has the next pass scroll along with the rows that get their height then.
    pub(super) fn follow(&self, ui: &Ui, list: egui::Id, scroll: &egui::scroll_area::ScrollAreaOutput<()>) {
        let later = self.later.get();
        if later != 0.0 {
            let id = list.with("offset");
            ui.data_mut(|d| {
                let offset = d.get_temp::<f32>(id).unwrap_or(scroll.state.clamped_offset().y);
                d.insert_temp(id, (offset + later).max(0.0));
                d.insert_temp(list.with("grown"), later);
            });
        }
    }
}

/// Where a list was told to scroll to in the last pass, and whether [`Anchor::follow`] had a part in it.
pub(super) fn given_offset(ui: &Ui, list: egui::Id) -> (Option<f32>, bool) {
    let (offset, grown) =
        ui.data_mut(|d| (d.remove_temp(list.with("offset")), d.remove_temp::<f32>(list.with("grown"))));
    if let Some(grown) = grown {
        flow::grown_above(list, grown);
    }
    (offset, grown.is_some())
}

/// Fades rows out above the composer, which they would otherwise be cut off at. Classic themes have
/// an edge there.
pub(super) fn paint_bottom_fade(ui: &Ui, p: &Palette, view: Rect) {
    if p.classic_controls() {
        return;
    }
    const HEIGHT: f32 = 16.0;
    let screen = ui.ctx().content_rect();
    let page = |at| p.glass.map_or(p.surface0, |g| crate::ui::glass::card_color(screen, at, p, g));
    let top = view.bottom() - HEIGHT;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(Pos2::new(view.left(), top), Color32::TRANSPARENT);
    mesh.colored_vertex(Pos2::new(view.right(), top), Color32::TRANSPARENT);
    mesh.colored_vertex(view.left_bottom(), page(view.left_bottom()));
    mesh.colored_vertex(view.right_bottom(), page(view.right_bottom()));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(Shape::mesh(mesh));
}

#[derive(Clone, Copy, Default)]
struct LatestReply {
    tail: Option<u64>,
    reply: Option<u64>,
    unseen: bool,
}

impl LatestReply {
    fn observe(&mut self, rows: &[TimelineRow], at_latest: bool) {
        let tail = rows.last().map(|row| row.id);
        if self.tail != tail {
            let reply = rows.iter().rev().find_map(|row| {
                if Some(row.id) == self.tail {
                    Some(self.reply)
                } else if matches!(row.kind, TimelineRowKind::Assistant { .. }) {
                    Some(Some(row.id))
                } else {
                    None
                }
            }).flatten();
            self.unseen |= self.tail.is_some() && reply.is_some() && self.reply != reply;
            self.tail = tail;
            self.reply = reply;
        }
        if at_latest {
            self.unseen = false;
        }
    }
}

pub(super) fn scroll_to_bottom_button(
    ui: &Ui,
    p: &Palette,
    list: egui::Id,
    view: Rect,
    below: f32,
    scroll_range: f32,
    rows: &[TimelineRow],
    activity: Option<(&str, Color32)>,
) -> bool {
    let id = list.with("scroll_to_bottom");
    let unseen = ui.data_mut(|data| {
        let latest = data.get_temp_mut_or_default::<LatestReply>(id);
        latest.observe(rows, below <= 40.0);
        latest.unseen
    });
    let shown = below > 80.0 || (unseen && below > 40.0);
    let opacity = flow::presence(id.with("shown"), shown);
    if opacity == 0.0 {
        return false;
    }
    let from = motion::mark(ui);
    let painter = ui.painter();
    let label = if unseen { "New reply" } else { "Jump to latest" };
    let tint = if unseen { p.on_accent(p.accent) } else { p.foreground };
    let galley = cached_no_wrap_galley(painter, label, ui_font(Weight::Medium, 12.0), tint);
    let action_width = galley.size().x + 48.0;
    let status = activity
        .map(|(label, dot)| {
            let text = cached_no_wrap_galley(painter, label, ui_font(Weight::Regular, 12.0), tint);
            (text, dot)
        })
        .filter(|(text, _)| action_width + text.size().x + 34.0 <= view.width() - 24.0);
    let status_width = status.as_ref().map_or(0.0, |(text, _)| text.size().x + 34.0);
    let pill_h = ui_row(32.0);
    let pill_w = (action_width + status_width).min((view.width() - 16.0).max(pill_h));
    let center_y = (view.bottom().round() - (pill_h * 0.5 + 12.0)).max(view.top() + pill_h * 0.5);
    let center = Pos2::new(view.center().x.round(), center_y);
    let rect = Rect::from_center_size(center, Vec2::new(pill_w, pill_h));
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|data| data.insert_temp(egui::Id::unique(JUMP_BUTTON), (pass, rect)));
    let resp = ui
        .interact(rect, id, if shown { Sense::click() } else { Sense::empty() })
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let glow = if resp.is_pointer_button_down_on() {
        1.0
    } else {
        motion::hover(id, resp.hovered() || resp.has_focus())
    };
    let fill = if unseen {
        if glow > 0.0 && !p.high_contrast {
            p.accent.lerp_to_gamma(p.accent_hover, glow)
        } else {
            p.accent
        }
    } else {
        p.surface2
    };
    let stroke = if resp.has_focus() {
        Stroke::new(1.5, p.border_focus)
    } else if unseen && p.high_contrast && (resp.hovered() || resp.has_focus()) {
        Stroke::new(1.5, p.border_focus)
    } else {
        Stroke::new(1.0, p.border_accent)
    };
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((pill_h * 0.5).round() as u8)
    };
    painter.rect(rect, radius, fill, stroke, StrokeKind::Inside);
    if !unseen && glow > 0.0 {
        painter.rect_filled(rect.shrink(1.0), radius, hover_fill(p).gamma_multiply(glow));
    }
    let arrow = Pos2::new(rect.left() + 17.0, center.y);
    let progress = (1.0 - below / scroll_range.max(1.0)).clamp(0.0, 1.0);
    let ring = if unseen { tint } else { p.accent_text() };
    // The Windows 2000 theme has a scroll bar that says the same.
    if !p.win2k {
        painter.circle_stroke(arrow, 9.5, Stroke::new(1.5, ring.gamma_multiply(0.22)));
    }
    if progress > 0.0 && !p.win2k {
        let steps = (32.0 * progress).ceil() as usize;
        let arc = (0..=steps)
            .map(|i| {
                let turns = progress * i as f32 / steps as f32 - 0.25;
                arrow + Vec2::angled(turns * std::f32::consts::TAU) * 9.5
            })
            .collect();
        painter.add(egui::Shape::line(arc, Stroke::new(1.5, ring)));
    }
    paint_icon(ui, Icon::ArrowDown, arrow, 14.0, tint);
    let label_max_w = (pill_w - 48.0).max(0.0);
    if galley.size().x <= label_max_w {
        let text_top = row_galley_top(painter, center.y, &galley);
        painter.galley(Pos2::new(rect.left() + 34.0, text_top), galley, tint);
    } else {
        paint_truncated_text(
            painter,
            rect.left() + 34.0,
            center.y,
            label_max_w,
            label,
            ui_font(Weight::Medium, 12.0),
            tint,
        );
    }
    if let Some((text, dot)) = status {
        let divider = (rect.left() + action_width).floor() + 0.5;
        painter.vline(divider, center.y - 7.0..=center.y + 7.0, Stroke::new(1.0, tint.gamma_multiply(0.24)));
        painter.circle_filled(Pos2::new(divider + 11.0, center.y), 3.0, if unseen { tint } else { dot });
        let text_top = row_galley_top(painter, center.y, &text);
        painter.galley(Pos2::new(divider + 20.0, text_top), text, tint);
    }
    flow::fade_since(ui, from, opacity);
    let clicked = resp.clicked();
    let tip = if unseen { "New reply. Jump to latest" } else { "Jump to latest" };
    let tip = activity.map_or_else(|| tip.to_owned(), |(label, _)| format!("{tip} · {label}"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, shown, &tip));
    if shown {
        let percent = (progress * 100.0).clamp(0.0, 100.0).floor();
        tooltip(resp, p, &format!("{tip} · {percent:.0}% through conversation"), None);
    }
    clicked
}

/// Where the latest [`scroll_to_bottom_button`] is.
const JUMP_BUTTON: &str = "timeline_jump_button";

/// The bottom of a message that would end at `anchor`, moved up where it would cover the button that
/// jumps to the latest row.
pub(in crate::ui) fn above_jump_button(ctx: &egui::Context, anchor: Pos2) -> Pos2 {
    let button = ctx.data(|data| data.get_temp::<(u64, Rect)>(egui::Id::unique(JUMP_BUTTON)));
    let shown = button.filter(|(pass, _)| *pass == ctx.cumulative_pass_nr());
    let covered = shown.map(|(_, rect)| rect).filter(|rect| {
        rect.x_range().contains(anchor.x) && rect.top() < anchor.y && rect.bottom() > anchor.y - rect.height()
    });
    covered.map_or(anchor, |rect| Pos2::new(anchor.x, rect.top() - 8.0))
}

pub(super) fn scrolling_body(ui: &mut Ui, key: &str, content: impl FnOnce(&mut Ui)) {
    let area = egui::ScrollArea::vertical()
        .max_height(360.0)
        .auto_shrink([false, true]);
    let shown = kept_scroll(ui, key, area, |ui, area| area.show(ui, content));
    if shown.content_size.y > shown.inner_rect.height() {
        // Keeps the fade off the card's border and round corners.
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn latest_button_marks_only_replies_that_arrive_while_reading_history() {
        let mut timeline = crate::state::AgentTimeline::new("agent");
        let mut push = |item: serde_json::Value| {
            timeline.push_item(serde_json::from_value(item).expect("item"), "", None);
            timeline.rows.clone()
        };
        let mut latest = LatestReply::default();
        let first = push(json!({"type": "assistant_message", "text": "First", "messageId": "a"}));
        latest.observe(&first, false);
        assert!(!latest.unseen);

        let tool = push(json!({"type": "tool_call", "callId": "c", "name": "Bash", "status": "completed"}));
        latest.observe(&tool, false);
        assert!(!latest.unseen);

        let second = push(json!({"type": "assistant_message", "text": "Second", "messageId": "b"}));
        latest.observe(&second, false);
        assert!(latest.unseen);
        latest.observe(&second, true);
        assert!(!latest.unseen);
    }

    #[test]
    fn unseen_jump_button_in_high_contrast_keeps_accent_fill_on_hover() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::HighContrastDark);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let mut timeline = crate::state::AgentTimeline::new("hc-agent");
        timeline.push_item(
            serde_json::from_value(json!({"type": "assistant_message", "text": "First", "messageId": "a"}))
                .unwrap(),
            "",
            None,
        );
        let list = egui::Id::unique("hc_jump_list");
        let run = |rows: &[TimelineRow], hover: Option<Pos2>| {
            let events = hover.into_iter().map(egui::Event::PointerMoved).collect();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    scroll_to_bottom_button(ui, &p, list, screen, 200.0, 600.0, rows, None);
                },
            );
            out.textures_delta.clear();
            out
        };
        let _ = run(&timeline.rows, None);
        timeline.push_item(
            serde_json::from_value(json!({"type": "assistant_message", "text": "Second", "messageId": "b"}))
                .unwrap(),
            "",
            None,
        );
        let _ = run(&timeline.rows, None);
        let pill = ctx
            .data(|d| d.get_temp::<(u64, Rect)>(egui::Id::unique(JUMP_BUTTON)))
            .expect("jump pill rect")
            .1;
        let hovered = run(&timeline.rows, Some(pill.center()));
        let painted_surface_hover = hovered.shapes.iter().any(|c| {
            matches!(&c.shape, Shape::Rect(r) if r.fill == p.surface_hover)
        });
        assert!(
            !painted_surface_hover,
            "High Contrast unseen jump button must not paint opaque surface_hover over accent fill"
        );
    }
}
