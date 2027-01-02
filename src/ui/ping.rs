//! Reusable RTS/radar map ping overlay for highlighting target UI elements (settings controls,
//! plugin toggles, sidebar entries, workspace rows, or opened conversations).

use crate::motion;
use crate::pane;
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::ui::widgets::{row_galley_top, truncated_galley};
use egui::{Align, Color32, CornerRadius, Id, LayerId, Order, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::time::Duration;

/// How long a locate ping ("show me where...") stays visible before expiring.
pub const PING_DURATION_SECS: f64 = 2.8;
/// How long a subtle action ping stays visible when a target is already in the viewport.
pub const SUBTLE_PING_DURATION_SECS: f64 = 1.8;
/// Maximum per-frame time step applied to ping progress so stalls never skip the beacon.
const MAX_STEP_SECS: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingMode {
    /// Explicit "show me where" ping: scrolls target into view and shows full concentric beacon.
    Locate,
    /// Subtle feedback ping after Manager performs an action: never force-scrolls and paints ONLY
    /// if the target rect is already visible within the user's current viewport.
    Subtle,
}

#[derive(Clone, Debug)]
struct ActivePing {
    target: String,
    label: Option<String>,
    mode: PingMode,
    duration: f64,
    elapsed: f64,
    last_time: Option<f64>,
    rect: Option<Rect>,
    scrolled: bool,
}

fn state_id() -> Id {
    Id::unique("hexu_ui_active_radar_ping")
}

/// Starts (or replaces) a full locate RTS/radar ping on `target` (scrolls into view if needed).
pub fn trigger(ctx: &egui::Context, target: impl Into<String>, label: Option<String>) {
    trigger_with_mode(ctx, target, label, PingMode::Locate);
}

/// Starts a subtle RTS/radar ping on `target` that paints ONLY when `target` is already visible
/// in the user's current viewport and never force-scrolls.
pub fn trigger_subtle(ctx: &egui::Context, target: impl Into<String>, label: Option<String>) {
    trigger_with_mode(ctx, target, label, PingMode::Subtle);
}

fn trigger_with_mode(
    ctx: &egui::Context,
    target: impl Into<String>,
    label: Option<String>,
    mode: PingMode,
) {
    let target = target.into();
    if target.trim().is_empty() {
        return;
    }
    let clean_label = label.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    });
    let duration = match mode {
        PingMode::Locate => PING_DURATION_SECS,
        PingMode::Subtle => SUBTLE_PING_DURATION_SECS,
    };
    ctx.data_mut(|data| {
        data.insert_temp(
            state_id(),
            ActivePing {
                target,
                label: clean_label,
                mode,
                duration,
                elapsed: 0.0,
                last_time: None,
                rect: None,
                scrolled: false,
            },
        );
    });
    ctx.request_repaint();
}

/// Returns the currently targeted ping ID, if a ping is active.
pub fn active_target(ctx: &egui::Context) -> Option<String> {
    ctx.data(|data| data.get_temp::<ActivePing>(state_id()).map(|p| p.target))
}

/// Returns whether the active ping currently has a recorded in-viewport rect to paint.
#[cfg(test)]
pub fn has_visible_rect(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<ActivePing>(state_id())
            .is_some_and(|p| p.rect.is_some())
    })
}

/// Advances the active ping clock at the start of a frame using clamped `f64` elapsed time.
pub fn begin_frame(ctx: &egui::Context, now_time: f64) {
    let Some(mut ping) = ctx.data(|data| data.get_temp::<ActivePing>(state_id())) else {
        return;
    };
    if let Some(prev) = ping.last_time {
        let dt = (now_time - prev).clamp(0.0, MAX_STEP_SECS);
        ping.elapsed += dt;
    }
    ping.last_time = Some(now_time);
    ping.rect = None;
    let expired = ping.elapsed >= ping.duration;
    ctx.data_mut(|data| {
        if expired {
            data.remove::<ActivePing>(state_id());
        } else {
            data.insert_temp(state_id(), ping);
        }
    });
}

/// Registers a painted UI element's rect if it matches the currently active ping target.
///
/// - For [`PingMode::Locate`], scrolls the element into view on the first matching frame.
/// - For [`PingMode::Subtle`], never scrolls and records the rect ONLY when it is already visible
///   inside both `ui.clip_rect()` and the viewport (`ctx.content_rect()`).
pub fn mark(ui: &mut Ui, target_id: &str, rect: Rect) {
    if let Some(scroll_rect) = record_mark(ui, target_id, rect) {
        ui.scroll_to_rect(scroll_rect.expand(ui_row(28.0)), Some(Align::Center));
    }
}

/// Registers a painted UI element's rect from a shared `&Ui` reference (never force-scrolls).
/// Ideal for sidebar rows and viewport-only subtle action pings.
pub fn mark_viewport(ui: &Ui, target_id: &str, rect: Rect) {
    let _ = record_mark(ui, target_id, rect);
}

fn record_mark(ui: &Ui, target_id: &str, rect: Rect) -> Option<Rect> {
    let mode = ui.ctx().data(|data| {
        data.get_temp::<ActivePing>(state_id())
            .filter(|ping| ping.target == target_id)
            .map(|ping| ping.mode)
    })?;
    let rounded = Rect::from_min_max(
        Pos2::new(rect.left().round(), rect.top().round()),
        Pos2::new(rect.right().round(), rect.bottom().round()),
    );
    if !rounded.is_positive() {
        return None;
    }
    if mode == PingMode::Subtle {
        let in_clip = ui.clip_rect().intersects(rounded);
        let viewport = ui.ctx().content_rect();
        let in_viewport = !viewport.is_positive() || viewport.intersects(rounded);
        if !in_clip || !in_viewport {
            return None;
        }
    }

    let mut should_scroll = false;
    ui.ctx().data_mut(|data| {
        if let Some(mut ping) = data.get_temp::<ActivePing>(state_id())
            && ping.target == target_id
        {
            ping.rect = Some(rounded);
            if mode == PingMode::Locate && !ping.scrolled {
                ping.scrolled = true;
                should_scroll = true;
            }
            data.insert_temp(state_id(), ping);
        }
    });
    should_scroll.then_some(rounded)
}

/// Paints the active RTS/radar ping on a foreground layer and schedules the next repaint.
pub fn paint_overlay(ctx: &egui::Context, p: &Palette) {
    let Some(ping) = ctx.data(|data| data.get_temp::<ActivePing>(state_id())) else {
        return;
    };
    let remaining = (ping.duration - ping.elapsed).max(0.0);
    if remaining <= 0.0 {
        ctx.data_mut(|data| data.remove::<ActivePing>(state_id()));
        return;
    }
    let Some(rect) = ping.rect else {
        // For subtle pings, if the target is not in the viewport, paint nothing and avoid
        // spinning the frame loop unnecessarily.
        if ping.mode == PingMode::Locate {
            ctx.request_repaint_after(Duration::from_millis(32));
        }
        return;
    };
    let animate = motion::is_on();
    let layer = LayerId::new(Order::Foreground, Id::unique("hexu_ui_radar_ping_layer"));
    let painter = ctx.layer_painter(layer);
    paint_radar_ping_styled(
        &painter,
        p,
        rect,
        ping.elapsed as f32,
        ping.duration as f32,
        ping.label.as_deref(),
        animate,
        ping.mode == PingMode::Subtle,
    );
    if animate {
        motion::keep_moving();
        ctx.request_repaint();
    } else {
        let secs = remaining.ceil().max(1.0) as i64;
        pane::changes_in(secs);
        ctx.request_repaint_after(Duration::from_secs_f64(remaining));
    }
}

/// Paints concentric RTS/radar ripple rings and a beacon highlight around `rect`.
///
/// When `animate` is false (Settings -> Motion off), draws a crisp static accent highlight ring
/// with no animated ripples.
pub fn paint_radar_ping(
    painter: &Painter,
    p: &Palette,
    rect: Rect,
    elapsed: f32,
    label: Option<&str>,
    animate: bool,
) {
    paint_radar_ping_styled(
        painter,
        p,
        rect,
        elapsed,
        PING_DURATION_SECS as f32,
        label,
        animate,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_radar_ping_styled(
    painter: &Painter,
    p: &Palette,
    rect: Rect,
    elapsed: f32,
    duration: f32,
    label: Option<&str>,
    animate: bool,
    subtle: bool,
) {
    if elapsed >= duration {
        return;
    }
    let fade_out = ((duration - elapsed) / 0.40).clamp(0.0, 1.0);
    let fade_in = (elapsed / 0.12).clamp(0.0, 1.0);
    let envelope = if animate { fade_in * fade_out } else { 1.0 };
    if envelope <= 0.001 {
        return;
    }

    let square_chrome = p.win2k || p.macos9 || p.nextstep;
    let accent = p.accent_text();
    let base_radius = if square_chrome {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(if subtle { 3 } else { 4 })
    } else {
        CornerRadius::same(if subtle { 6 } else { 8 })
    };
    let pad = if subtle { 1.0 } else { 2.0 };
    let intensity = if subtle { 0.72 } else { 1.0 };
    let base_stroke_w = if p.high_contrast {
        if subtle { 2.0 } else { crate::high_contrast::FOCUS_WIDTH }
    } else if subtle {
        1.5
    } else {
        2.0
    };

    // Highlighted wash and crisp beacon outline around the target control.
    let wash_alpha = (if animate { 0.11 * envelope } else { 0.10 }) * intensity;
    let stroke_alpha = if p.high_contrast {
        envelope
    } else {
        0.90 * envelope * intensity
    };
    painter.rect_filled(rect.expand(pad), base_radius, accent.gamma_multiply(wash_alpha));
    painter.rect_stroke(
        rect.expand(pad),
        base_radius,
        Stroke::new(base_stroke_w, accent.gamma_multiply(stroke_alpha)),
        StrokeKind::Outside,
    );

    if animate {
        let center = rect.center();
        let base_r = rect.height().max(18.0) * if subtle { 0.36 } else { 0.42 };
        let max_expand = if subtle {
            (rect.width() * 0.16).clamp(14.0, 28.0)
        } else {
            (rect.width() * 0.28).clamp(24.0, 56.0)
        };

        let waves: usize = if subtle { 2 } else { 3 };
        let wave_period: f32 = if subtle { 0.90 } else { 1.05 };
        for wave in 0..waves {
            let offset = wave as f32 * (wave_period / waves as f32);
            let local = elapsed - offset;
            if local < 0.0 {
                continue;
            }
            let phase = (local % wave_period) / wave_period;
            let eased = 1.0 - (1.0 - phase).powi(3);
            let alpha = (1.0 - phase).powf(1.4) * 0.85 * envelope * intensity;
            if alpha <= 0.01 {
                continue;
            }

            let spread = eased * max_expand * 0.42;
            let pulse_rect = rect.expand(pad + spread);
            let stroke_w = (if subtle { 1.6 } else { 2.2 }) - 0.8 * eased;
            let pulse_radius = if square_chrome {
                CornerRadius::ZERO
            } else if p.winxp {
                CornerRadius::same(4)
            } else {
                CornerRadius::same((6.0 + spread * 0.35).round().min(18.0) as u8)
            };
            painter.rect_stroke(
                pulse_rect,
                pulse_radius,
                Stroke::new(stroke_w.max(1.0), accent.gamma_multiply(alpha)),
                StrokeKind::Outside,
            );

            let circle_r = base_r + eased * max_expand;
            painter.circle_stroke(
                center,
                circle_r,
                Stroke::new(if subtle { 1.2 } else { 1.5 }, accent.gamma_multiply(alpha * 0.72)),
            );
        }
    }

    if !subtle {
        // Corner targeting ticks for unmistakable RTS beacon read (both animated and static).
        let tick = 6.0;
        let b = rect.expand(4.0);
        let tick_alpha = if p.high_contrast { envelope } else { 0.95 * envelope };
        let tick_stroke = Stroke::new(2.0, accent.gamma_multiply(tick_alpha));
        for (corner, dx, dy) in [
            (b.left_top(), 1.0, 1.0),
            (b.right_top(), -1.0, 1.0),
            (b.left_bottom(), 1.0, -1.0),
            (b.right_bottom(), -1.0, -1.0),
        ] {
            painter.line_segment([corner, corner + Vec2::new(dx * tick, 0.0)], tick_stroke);
            painter.line_segment([corner, corner + Vec2::new(0.0, dy * tick)], tick_stroke);
        }
    }

    if let Some(text) = label.filter(|s| !s.is_empty() && !subtle) {
        let font = ui_font(Weight::SemiBold, 11.5);
        let fill_color = p.accent;
        let fg = p.on_accent(fill_color).gamma_multiply(envelope);
        let clip = painter.clip_rect();
        let pad_x = ui_px(8.0);
        let margin = 8.0;
        let galley = if clip.is_finite() {
            let max_text_w = (clip.width() - (margin + pad_x) * 2.0).max(40.0);
            truncated_galley(painter, text, font, Color32::PLACEHOLDER, max_text_w)
        } else {
            painter.layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
        };
        let pill_w = (galley.size().x + pad_x * 2.0).ceil();
        let pill_h = (galley.size().y + ui_row(8.0)).max(ui_row(20.0)).ceil();
        let min_x = if clip.is_finite() { clip.left() + margin } else { margin };
        let min_y = if clip.is_finite() { clip.top() + margin } else { margin };
        let above_y = rect.top() - pill_h - margin;
        let pill_y = if above_y >= min_y {
            above_y
        } else {
            let below_y = rect.bottom() + margin;
            if clip.is_finite() {
                below_y.min((clip.bottom() - pill_h - margin).max(min_y))
            } else {
                below_y
            }
        };
        let max_x = if clip.is_finite() {
            (clip.right() - margin - pill_w).max(min_x)
        } else {
            f32::INFINITY
        };
        let pill_x = (rect.right() - pill_w).clamp(min_x, max_x).floor().max(min_x);
        let pill_y = pill_y.floor().max(min_y);
        let pill_rect = Rect::from_min_size(Pos2::new(pill_x, pill_y), Vec2::new(pill_w, pill_h));
        let pill_radius = if square_chrome {
            CornerRadius::ZERO
        } else if p.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same((pill_h * 0.5).round().min(255.0) as u8)
        };
        let fill_alpha = if p.high_contrast || p.eink { envelope } else { 0.95 * envelope };
        painter.rect_filled(
            pill_rect,
            pill_radius,
            fill_color.gamma_multiply(fill_alpha),
        );
        if p.high_contrast || p.eink {
            let border_color = if p.high_contrast { p.border_accent } else { p.border };
            painter.rect_stroke(
                pill_rect,
                pill_radius,
                Stroke::new(1.0, border_color.gamma_multiply(envelope)),
                StrokeKind::Outside,
            );
        }
        painter.galley(
            Pos2::new(
                (pill_rect.left() + pad_x).round(),
                row_galley_top(painter, pill_rect.center().y, &galley).round(),
            ),
            galley,
            fg,
        );
    }
}

/// Clears any active ping (used in tests or on host disconnect).
#[allow(dead_code)]
pub fn clear(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<ActivePing>(state_id()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    #[test]
    fn ping_lifecycle_clamps_stall_steps_and_expires_after_duration() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);

        trigger(&ctx, "settings.terminal_font_size", Some("Terminal font size".into()));
        assert_eq!(active_target(&ctx).as_deref(), Some("settings.terminal_font_size"));

        // First frame initializes clock.
        begin_frame(&ctx, 10.0);
        assert_eq!(active_target(&ctx).as_deref(), Some("settings.terminal_font_size"));

        // A huge 20s stall jump is clamped to MAX_STEP_SECS so the ping is not skipped.
        begin_frame(&ctx, 30.0);
        assert!(active_target(&ctx).is_some());

        // Painting both animated and static (motion off) paths produces shapes without panic.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(240.0, 32.0));
            mark(ui, "settings.terminal_font_size", rect);
            paint_radar_ping(ui.painter(), &p, rect, 0.5, Some("Terminal font size"), true);
            paint_radar_ping(ui.painter(), &p, rect, 0.5, Some("Terminal font size"), false);
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());

        // Stepping in normal increments until past PING_DURATION_SECS auto-expires the ping.
        let mut t = 30.0;
        for _ in 0..80 {
            t += 0.04;
            begin_frame(&ctx, t);
        }
        assert_eq!(active_target(&ctx), None);
    }

    #[test]
    fn subtle_ping_paints_only_when_target_is_already_within_viewport() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));

        // Off-screen rect must NOT be marked for a subtle ping.
        trigger_subtle(&ctx, "workspace.ws-offscreen", None);
        begin_frame(&ctx, 1.0);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_clip_rect(screen);
                let offscreen = Rect::from_min_size(Pos2::new(10.0, 1200.0), Vec2::new(220.0, 28.0));
                mark(ui, "workspace.ws-offscreen", offscreen);
            },
        );
        out.textures_delta.clear();
        assert!(
            !has_visible_rect(&ctx),
            "subtle ping must ignore off-screen target rects"
        );

        // In-viewport rect IS marked for a subtle ping.
        trigger_subtle(&ctx, "workspace.ws-visible", None);
        begin_frame(&ctx, 1.1);
        let mut out2 = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_clip_rect(screen);
                let visible = Rect::from_min_size(Pos2::new(10.0, 120.0), Vec2::new(220.0, 28.0));
                mark(ui, "workspace.ws-visible", visible);
            },
        );
        out2.textures_delta.clear();
        assert!(
            has_visible_rect(&ctx),
            "subtle ping must record rect when target is inside the current viewport"
        );
    }

    #[test]
    fn label_pill_truncates_and_stays_inside_narrow_viewport_across_themes() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(220.0, 180.0));
        let target = Rect::from_min_size(Pos2::new(24.0, 28.0), Vec2::new(180.0, 28.0));
        let long_label = "A very long settings label that would otherwise overflow a narrow viewport";

        for kind in [
            ThemeKind::PaseoDark,
            ThemeKind::Light,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::EInk,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
        ] {
            let p = Palette::for_theme(kind);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(clip),
                    ..Default::default()
                },
                |ui| {
                    ui.set_clip_rect(clip);
                    paint_radar_ping(ui.painter(), &p, target, 0.5, Some(long_label), true);
                },
            );
            let pill_rects: Vec<Rect> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT && r.rect.width() > 40.0 => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
            assert!(!pill_rects.is_empty(), "{kind:?} should draw beacon and pill");
            for r in pill_rects {
                if r != target.expand(2.0) {
                    assert!(
                        r.left() >= clip.left() && r.right() <= clip.right(),
                        "{kind:?} pill {r:?} overflowed clip {clip:?}"
                    );
                    assert!(
                        r.top() >= clip.top() && r.bottom() <= clip.bottom(),
                        "{kind:?} pill {r:?} overflowed clip vertically {clip:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn static_locate_ping_draws_corner_ticks_and_respects_expiry() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::HighContrastDark);
        let target = Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(180.0, 28.0));

        let mut active = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_radar_ping(ui.painter(), &p, target, 0.2, None, false);
        });
        let lines = active
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::Shape::LineSegment { .. }))
            .count();
        active.textures_delta.clear();
        assert_eq!(lines, 8, "static locate ping should paint 4x2 corner targeting ticks");

        let mut expired = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_radar_ping(ui.painter(), &p, target, PING_DURATION_SECS as f32, None, false);
        });
        let shape_count = expired.shapes.len();
        expired.textures_delta.clear();
        assert_eq!(shape_count, 0, "expired static ping must not paint");
    }
}
