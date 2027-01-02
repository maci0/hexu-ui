//! High-refresh smooth scrolling physics for mouse wheels and touchpads.
//!
//! Fixes four sources of sluggish scrolling on Linux (especially 120 Hz+ Wayland):
//! 1. `egui-winit 0.38` reports raw Wayland surface pixels without GTK 4's 2.5x scale, making
//!    touchpads ~2.5x slower than native desktop apps.
//! 2. `egui`'s `WheelState` routes fast touchpad deltas (`>= 8 pt`) into a 100 ms low-pass filter
//!    instead of 1:1 finger tracking, and uses a sluggish 220 ms exponential tail for mouse wheels.
//! 3. Touchpad momentum glides use EMA flick velocity + analytical `UIScrollView`-style exponential
//!    decay down to 0.35 pt remaining distance (no abrupt cutoff at 40 pt/s).
//! 4. Mouse wheel notches use a zero-overshoot critically-damped spring with instant frame-0
//!    response, smooth velocity carryover across rapid spins, and instant direction reversal.

use egui::{Context, Event, MouseWheelUnit, Pos2, TouchPhase, Vec2};
use std::time::Duration;

/// Points scrolled per discrete wheel notch (Chrome parity: 120 Linux, 100 Windows, 40 macOS).
pub const WHEEL_STEP: f32 = fastframe_scroll::WHEEL_STEP;

/// GTK 4 / Chrome touchpad scroll multiplier for Wayland surfaces when `egui-winit` passes
/// unscaled surface pixels.
const WAYLAND_TOUCHPAD_SCALE: f32 = 2.5;

/// Environment overrides for touchpad scale (honors `fastframe-scroll`'s variable too).
const TOUCHPAD_SCALE_ENV: &str = fastframe_scroll::TOUCHPAD_SCALE_ENV;
const HEXU_UI_TOUCHPAD_SCALE_ENV: &str = "HEXU_UI_TOUCHPAD_SCALE";

/// Quiet gap (seconds) after which an unannounced touchpad gesture (X11) is treated as lifted.
const GESTURE_GAP: f64 = 0.11;
/// Resting time (seconds) before an announced lift cancels momentum.
const GLIDE_REST: f64 = 0.085;
/// EMA time constant (seconds) for measuring touchpad flick release velocity.
const VEL_EMA_TAU: f32 = 0.024;
/// Exponential decay time constant (seconds) for touchpad momentum glide (`UIScrollView`-like).
const GLIDE_DECAY: f32 = 0.45;
/// Minimum release velocity (pt/s) to initiate a touchpad glide.
const GLIDE_START: f32 = 90.0;
/// Remaining coast distance (pt) below which glide settles cleanly to rest.
const GLIDE_STOP_DIST: f32 = 0.35;
/// Maximum initial glide velocity (pt/s) to guard against bogus timestamp deltas.
const GLIDE_MAX_SPEED: f32 = 18_000.0;
/// Pointer movement (pt) that cancels an ongoing glide so momentum never bleeds into another pane.
const GLIDE_DRIFT: f32 = 8.0;
/// Horizontal-to-vertical ratio needed to lock a touchpad swipe horizontally.
const SIDEWAYS: f32 = 1.25;

/// Critically-damped spring time constant (seconds) for discrete mouse wheel smoothing.
/// ~95% settled in 115 ms with zero overshoot and C1-continuous velocity across notches.
const WHEEL_SPRING_TAU: f32 = 0.038;
/// Initial velocity kick fraction (`0 < k < 1` guarantees strictly monotonic, zero-overshoot motion).
const WHEEL_KICK: f32 = 0.45;
/// Stop threshold (pt) for flushing the final sub-pixel remainder of a wheel spring.
const WHEEL_STOP_EPS: f32 = 0.25;
/// Max gap (seconds) between consecutive same-direction notches to build spin acceleration.
const WHEEL_ACCEL_GAP: f64 = 0.14;
/// Max spin acceleration step count (1.0 + 0.17 * 5 = 1.85x at sustained rapid spin).
const WHEEL_ACCEL_MAX_STREAK: f32 = 5.0;
const WHEEL_ACCEL_PER_NOTCH: f32 = 0.17;
/// Pointer drift (pt) that stops an in-flight wheel animation when moving to another pane.
const WHEEL_DRIFT: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}

/// Smooth scrolling controller for one window.
#[derive(Debug)]
pub struct SmoothScrolling {
    initialized: bool,
    wheel_step: f32,
    touchpad_scale: f32,
    touchpad_help: bool,
    from_trackpad: bool,

    // Touchpad gesture + momentum glide state
    gesture_active: bool,
    ema_vel: Vec2,
    last_move_time: Option<f64>,
    glide: Option<Vec2>,
    glide_at: Option<Pos2>,
    lift_announced: bool,
    lock: Option<(Axis, f64)>,

    // Mouse wheel critically-damped spring state
    wheel_remaining: Vec2,
    wheel_vel: Vec2,
    wheel_at: Option<Pos2>,
    last_wheel_time: Option<f64>,
    last_wheel_sign: Vec2,
    wheel_streak: f32,

    /// True when the previous frame emitted a final scroll delta and stopped; requests one
    /// extra repaint so `egui::ScrollArea::end`'s updated offset renders immediately.
    needs_settle_repaint: bool,
}

impl Default for SmoothScrolling {
    fn default() -> Self {
        let is_linux = cfg!(any(target_os = "linux", target_os = "freebsd"));
        let is_wayland = is_linux
            && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let default_scale = if is_wayland {
            WAYLAND_TOUCHPAD_SCALE
        } else {
            1.0
        };
        let touchpad_scale = env_scale(HEXU_UI_TOUCHPAD_SCALE_ENV)
            .or_else(|| env_scale(TOUCHPAD_SCALE_ENV))
            .unwrap_or(default_scale);
        Self::with(platform_wheel_step(), touchpad_scale, is_linux)
    }
}

impl SmoothScrolling {
    fn with(wheel_step: f32, touchpad_scale: f32, touchpad_help: bool) -> Self {
        Self {
            initialized: false,
            wheel_step,
            touchpad_scale,
            touchpad_help,
            from_trackpad: false,
            gesture_active: false,
            ema_vel: Vec2::ZERO,
            last_move_time: None,
            glide: None,
            glide_at: None,
            lift_announced: false,
            lock: None,
            wheel_remaining: Vec2::ZERO,
            wheel_vel: Vec2::ZERO,
            wheel_at: None,
            last_wheel_time: None,
            last_wheel_sign: Vec2::ZERO,
            wheel_streak: 0.0,
            needs_settle_repaint: false,
        }
    }

    #[inline]
    pub fn initialized(&self) -> bool {
        self.initialized
    }

    /// True whenever any scroll animation, glide, touchpad gesture, or final settle repaint is active.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.glide.is_some()
            || self.gesture_active
            || self.wheel_remaining != Vec2::ZERO
            || self.wheel_vel != Vec2::ZERO
            || self.needs_settle_repaint
    }

    #[allow(dead_code)]
    #[inline]
    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }

    #[allow(dead_code)]
    #[inline]
    pub fn from_trackpad(&self) -> bool {
        self.from_trackpad
    }

    #[allow(dead_code)]
    pub fn set_touchpad_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.touchpad_scale = scale;
        }
    }

    #[allow(dead_code)]
    pub fn touchpad_scale(&self) -> f32 {
        self.touchpad_scale
    }

    #[allow(dead_code)]
    pub fn stop(&mut self) {
        self.gesture_active = false;
        self.ema_vel = Vec2::ZERO;
        self.last_move_time = None;
        self.glide = None;
        self.glide_at = None;
        self.lock = None;
        self.wheel_remaining = Vec2::ZERO;
        self.wheel_vel = Vec2::ZERO;
        self.wheel_at = None;
        self.wheel_streak = 0.0;
        self.needs_settle_repaint = false;
    }

    /// Runs scroll physics once per frame before any `ScrollArea` reads `smooth_scroll_delta`.
    pub fn apply(&mut self, ctx: &Context) {
        if !self.initialized {
            let default_step = egui::InputOptions::default().line_scroll_speed;
            if ctx.options(|o| o.input_options.line_scroll_speed) == default_step {
                ctx.options_mut(|o| o.input_options.line_scroll_speed = self.wheel_step);
            }
            self.initialized = true;
        }

        let first_pass = ctx.current_pass_index() == 0;
        if !first_pass {
            // Avoid double-applying scroll deltas on `request_discard` retries in the same frame.
            ctx.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            return;
        }

        if self.needs_settle_repaint {
            self.needs_settle_repaint = false;
        }

        let options = ctx.options(|o| o.input_options);
        let (now, dt, pointer, any_down, batch) = ctx.input(|i| {
            (
                i.time,
                i.stable_dt.clamp(0.001, 0.05),
                i.pointer.latest_pos(),
                i.pointer.any_down(),
                read_wheel_batch(&i.events, &options, self.wheel_step, viewport_h_from(i)),
            )
        });

        // Leave Ctrl+scroll zoom untouched so egui handles zoom_delta normally.
        if batch.is_zoom {
            return;
        }

        self.lift_announced |= batch.announced;

        // Any mouse press immediately cancels coasting and spring animations.
        if any_down {
            self.glide = None;
            self.wheel_remaining = Vec2::ZERO;
            self.wheel_vel = Vec2::ZERO;
            self.gesture_active = false;
            self.ema_vel = Vec2::ZERO;
            self.last_move_time = None;
        }

        let mut frame_delta = Vec2::ZERO;

        // --- 1. Touchpad (Point) input: zero-lag 1:1 tracking + EMA flick velocity ---
        if batch.point_delta != Vec2::ZERO {
            self.from_trackpad = true;
            self.glide = None;
            self.wheel_remaining = Vec2::ZERO;
            self.wheel_vel = Vec2::ZERO;
            self.wheel_streak = 0.0;

            let scale = if self.touchpad_help {
                self.touchpad_scale
            } else {
                1.0
            };
            let mut scaled = batch.point_delta * scale;
            scaled = self.apply_axis_lock(scaled, batch.forced, true, now);
            frame_delta += scaled;

            if self.touchpad_help {
                let sample_dt = self
                    .last_move_time
                    .map(|prev| (now - prev) as f32)
                    .filter(|&d| d > 0.0 && d <= 0.12)
                    .unwrap_or(dt)
                    .clamp(0.004, 0.06);
                let inst_vel = scaled / sample_dt;
                if self.gesture_active {
                    let alpha = 1.0 - (-sample_dt / VEL_EMA_TAU).exp();
                    self.ema_vel += (inst_vel - self.ema_vel) * alpha;
                } else {
                    self.ema_vel = inst_vel;
                }
                self.gesture_active = true;
                self.last_move_time = Some(now);
                self.glide_at = pointer;

                // When the platform doesn't announce TouchPhase::End (X11), wake up for quiet-gap lift.
                if !self.lift_announced {
                    ctx.request_repaint_after(Duration::from_secs_f64(GESTURE_GAP * 0.5));
                }
            }
        }

        // --- 2. Touchpad lift detection (announced or X11 quiet gap) -> momentum glide ---
        // Handle `TouchPhase::End` even when Wayland coalesces it into the same frame as the final `Move`.
        let quiet = !self.lift_announced
            && batch.point_delta == Vec2::ZERO
            && self
                .last_move_time
                .is_some_and(|at| now - at > GESTURE_GAP);
        if self.touchpad_help && self.gesture_active && (batch.lifted || quiet) {
            let rested = batch.lifted
                && batch.point_delta == Vec2::ZERO
                && self
                    .last_move_time
                    .is_some_and(|at| now - at > GLIDE_REST);
            let mut speed = if rested { Vec2::ZERO } else { self.ema_vel };
            if let Some((axis, _)) = self.lock {
                match axis {
                    Axis::Horizontal => speed.y = 0.0,
                    Axis::Vertical => speed.x = 0.0,
                }
            }
            let mag = speed.length();
            if mag > GLIDE_MAX_SPEED {
                speed *= GLIDE_MAX_SPEED / mag;
            }
            self.glide = (mag >= GLIDE_START && !crate::motion::is_calm()).then_some(speed);
            self.glide_at = pointer;
            self.gesture_active = false;
            self.ema_vel = Vec2::ZERO;
            self.last_move_time = None;
        } else if self.touchpad_help
            && self.gesture_active
            && batch.point_delta == Vec2::ZERO
            && !self.lift_announced
        {
            ctx.request_repaint_after(Duration::from_secs_f64(GESTURE_GAP * 0.5));
        } else if batch.lifted && !self.gesture_active {
            // Cleanly clear stale gesture state if a bare End arrives.
            self.ema_vel = Vec2::ZERO;
            self.last_move_time = None;
        }

        // --- 3. Discrete mouse wheel (Line/Page): critically-damped spring with spin boost ---
        if batch.wheel_pts != Vec2::ZERO {
            self.from_trackpad = false;
            self.glide = None;
            self.gesture_active = false;
            self.ema_vel = Vec2::ZERO;
            self.last_move_time = None;
            self.lock = None;

            let dir = Vec2::new(
                if batch.wheel_pts.x != 0.0 {
                    batch.wheel_pts.x.signum()
                } else {
                    0.0
                },
                if batch.wheel_pts.y != 0.0 {
                    batch.wheel_pts.y.signum()
                } else {
                    0.0
                },
            );
            let same_dir = dir == self.last_wheel_sign
                && self
                    .last_wheel_time
                    .is_some_and(|prev| now - prev <= WHEEL_ACCEL_GAP);
            if same_dir {
                self.wheel_streak = (self.wheel_streak + 1.0).min(WHEEL_ACCEL_MAX_STREAK);
            } else {
                self.wheel_streak = 0.0;
            }
            self.last_wheel_time = Some(now);
            self.last_wheel_sign = dir;

            let accel = 1.0 + WHEEL_ACCEL_PER_NOTCH * self.wheel_streak;
            let impulse = batch.wheel_pts * accel;
            for d in 0..2 {
                if impulse[d] == 0.0 {
                    continue;
                }
                // Instant direction reversal: never fight the user's hand.
                if self.wheel_remaining[d] * impulse[d] < 0.0 {
                    self.wheel_remaining[d] = 0.0;
                    self.wheel_vel[d] = 0.0;
                }
                self.wheel_remaining[d] += impulse[d];
                if self.wheel_vel[d] * impulse[d] <= 0.0 {
                    self.wheel_vel[d] =
                        self.wheel_remaining[d] * (WHEEL_KICK / WHEEL_SPRING_TAU);
                }
            }
            self.wheel_at = pointer;
        }

        // --- 4. Advance touchpad momentum glide ---
        if let Some(speed) = self.glide {
            if drifted(self.glide_at, pointer, GLIDE_DRIFT) || crate::motion::is_calm() {
                self.glide = None;
            } else if batch.point_delta != Vec2::ZERO {
                // This frame already applied the final finger delta; start coasting on the next VSync.
                ctx.request_repaint();
            } else {
                let next = speed * (-dt / GLIDE_DECAY).exp();
                let step = (speed - next) * GLIDE_DECAY;
                frame_delta += step;
                if next.length() * GLIDE_DECAY < GLIDE_STOP_DIST {
                    self.glide = None;
                    self.needs_settle_repaint = true;
                } else {
                    self.glide = Some(next);
                }
                ctx.request_repaint();
            }
        }

        // --- 5. Advance mouse wheel critically-damped spring ---
        if self.wheel_remaining != Vec2::ZERO || self.wheel_vel != Vec2::ZERO {
            if drifted(self.wheel_at, pointer, WHEEL_DRIFT) {
                self.wheel_remaining = Vec2::ZERO;
                self.wheel_vel = Vec2::ZERO;
            } else if crate::motion::is_calm() {
                frame_delta += std::mem::take(&mut self.wheel_remaining);
                self.wheel_vel = Vec2::ZERO;
            } else {
                let mut step = Vec2::ZERO;
                let w = 1.0 / WHEEL_SPRING_TAU;
                let e = (-w * dt).exp();
                for d in 0..2 {
                    if self.wheel_remaining[d] == 0.0 && self.wheel_vel[d] == 0.0 {
                        continue;
                    }
                    let x = -self.wheel_remaining[d];
                    let v = self.wheel_vel[d];
                    let a = v + w * x;
                    let new_x = (x + a * dt) * e;
                    let new_v = (v - a * w * dt) * e;
                    let new_rem = -new_x;
                    if new_rem.abs() < WHEEL_STOP_EPS
                        && (new_v * WHEEL_SPRING_TAU).abs() < WHEEL_STOP_EPS
                    {
                        step[d] = self.wheel_remaining[d];
                        self.wheel_remaining[d] = 0.0;
                        self.wheel_vel[d] = 0.0;
                    } else {
                        step[d] = new_x - x;
                        self.wheel_remaining[d] = new_rem;
                        self.wheel_vel[d] = new_v;
                    }
                }
                frame_delta += step;
                if self.wheel_remaining == Vec2::ZERO && self.wheel_vel == Vec2::ZERO {
                    self.needs_settle_repaint = true;
                }
                ctx.request_repaint();
            }
        }

        // Always overwrite `smooth_scroll_delta` so egui's internal 100 ms `unprocessed_wheel_delta`
        // tail never double-scrolls or lags behind our physics.
        ctx.input_mut(|i| i.smooth_scroll_delta = frame_delta);
        if frame_delta != Vec2::ZERO && !self.is_active() {
            // A 1:1 touchpad frame updates ScrollArea::state.offset in `end()`; paint next VSync.
            self.needs_settle_repaint = true;
            ctx.request_repaint();
        }
    }

    fn apply_axis_lock(
        &mut self,
        delta: Vec2,
        forced: Option<Axis>,
        in_points: bool,
        now: f64,
    ) -> Vec2 {
        let held = forced.or_else(|| {
            self.lock
                .filter(|(_, at)| now - at < GESTURE_GAP && in_points)
                .map(|(axis, _)| axis)
        });
        let axis = match held {
            Some(axis) => axis,
            None if delta.x.abs() > delta.y.abs() * SIDEWAYS => Axis::Horizontal,
            None => Axis::Vertical,
        };
        self.lock = Some((axis, now));
        match axis {
            Axis::Horizontal => Vec2::new(delta.x, 0.0),
            Axis::Vertical => Vec2::new(0.0, delta.y),
        }
    }
}

#[inline]
fn viewport_h_from(i: &egui::InputState) -> f32 {
    i.viewport_rect().height().max(1.0)
}

fn platform_wheel_step() -> f32 {
    #[cfg(windows)]
    {
        // Reuse fastframe-scroll's default Windows step when system setting is unavailable.
        fastframe_scroll::WHEEL_STEP
    }
    #[cfg(not(windows))]
    {
        WHEEL_STEP
    }
}

fn env_scale(name: &str) -> Option<f32> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
}

#[inline]
fn drifted(from: Option<Pos2>, to: Option<Pos2>, max_dist: f32) -> bool {
    match (from, to) {
        (Some(from), Some(to)) => from.distance(to) > max_dist,
        (from, to) => from != to,
    }
}

#[derive(Debug, Default)]
struct WheelBatch {
    point_delta: Vec2,
    wheel_pts: Vec2,
    lifted: bool,
    announced: bool,
    forced: Option<Axis>,
    is_zoom: bool,
}

fn read_wheel_batch(
    events: &[Event],
    options: &egui::InputOptions,
    wheel_step: f32,
    viewport_height: f32,
) -> WheelBatch {
    let mut batch = WheelBatch::default();
    for event in events {
        if let Event::MouseWheel {
            unit,
            delta,
            phase,
            modifiers,
            ..
        } = event
        {
            if modifiers.matches_any(options.zoom_modifier) {
                batch.is_zoom = true;
                continue;
            }
            let horizontal = modifiers.matches_any(options.horizontal_scroll_modifier);
            let vertical = modifiers.matches_any(options.vertical_scroll_modifier);
            let forced = match (horizontal, vertical) {
                (true, false) => Some(Axis::Horizontal),
                (false, true) => Some(Axis::Vertical),
                _ => None,
            };
            batch.forced = forced;
            let orient = |v: Vec2| match forced {
                Some(Axis::Horizontal) => Vec2::new(v.x + v.y, 0.0),
                Some(Axis::Vertical) => Vec2::new(0.0, v.x + v.y),
                None => v,
            };
            match unit {
                MouseWheelUnit::Point => {
                    batch.point_delta += orient(*delta);
                }
                MouseWheelUnit::Line => {
                    batch.wheel_pts += orient(*delta * wheel_step);
                }
                MouseWheelUnit::Page => {
                    batch.wheel_pts += orient(*delta * viewport_height);
                }
            }
            batch.lifted |= matches!(phase, TouchPhase::End | TouchPhase::Cancel);
            batch.announced |= *phase != TouchPhase::Move;
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, MouseWheelSource, RawInput, pos2, vec2};

    fn run_step(
        ctx: &Context,
        scrolling: &mut SmoothScrolling,
        time: f64,
        dt: f32,
        events: Vec<Event>,
    ) -> Vec2 {
        let input = RawInput {
            time: Some(time),
            predicted_dt: dt,
            events,
            ..Default::default()
        };
        let mut delta = Vec2::ZERO;
        let out = ctx.run_ui(input, |ui| {
            scrolling.apply(ui.ctx());
            delta = ui.input(|i| i.smooth_scroll_delta);
        });
        out.drop_without_applying_deltas();
        delta
    }

    #[test]
    fn mouse_wheel_notch_is_monotonic_zero_overshoot_and_exact_distance() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let ptr = pos2(300.0, 300.0);
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };

        let first = run_step(&ctx, &mut s, 0.0, dt, vec![Event::PointerMoved(ptr), wheel]);
        assert!(first.y < -8.0, "frame 0 should respond immediately, got {first:?}");
        let mut total = first.y;
        let mut t = dt as f64;
        for _ in 0..80 {
            let d = run_step(&ctx, &mut s, t, dt, Vec::new());
            assert!(d.y <= 0.0, "must never overshoot/reverse, got {d:?}");
            total += d.y;
            t += dt as f64;
            if !s.is_active() {
                break;
            }
        }
        assert!(
            (total - (-120.0)).abs() < 0.01,
            "single notch must travel exact -120 pt, got {total}"
        );
        assert!(!s.is_active());
    }

    #[test]
    fn zen_mode_scrolls_a_notch_in_one_step() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        crate::motion::set_calm(true);
        let first = run_step(&ctx, &mut s, 0.0, dt, vec![wheel]);
        let second = run_step(&ctx, &mut s, f64::from(dt), dt, Vec::new());
        crate::motion::set_calm(false);
        assert_eq!((first.y, second.y), (-120.0, 0.0));
    }

    #[test]
    fn mouse_wheel_reverses_direction_instantly() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let down = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -2.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        let up = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };

        let d0 = run_step(&ctx, &mut s, 0.0, dt, vec![down]);
        assert!(d0.y < 0.0);
        let d1 = run_step(&ctx, &mut s, dt as f64, dt, vec![up]);
        assert!(d1.y > 0.0, "reversing wheel must scroll upward on the same frame, got {d1:?}");
    }

    #[test]
    fn touchpad_tracks_1_to_1_with_wayland_scale_and_glides_smoothly_on_lift() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let ptr = pos2(400.0, 400.0);
        let mut t = 0.0;

        // Large 12 pt deltas (which egui 0.38's WheelState would trap in unprocessed_wheel_delta)
        // must move 1:1 immediately scaled by 2.5x = -30 pt per frame.
        for i in 0..6 {
            let phase = if i == 0 {
                TouchPhase::Start
            } else {
                TouchPhase::Move
            };
            let evs = vec![
                Event::PointerMoved(ptr),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -12.0),
                    phase,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ];
            let d = run_step(&ctx, &mut s, t, dt, evs);
            assert!(
                (d.y - (-30.0)).abs() < 0.01,
                "touchpad must move 1:1 * 2.5x without lag, frame {i} got {d:?}"
            );
            t += dt as f64;
        }

        // Lift fingers -> momentum glide starts and decelerates monotonically to a gentle stop.
        let end = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::ZERO,
            phase: TouchPhase::End,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        };
        let d_lift = run_step(&ctx, &mut s, t, dt, vec![end]);
        assert!(s.gliding(), "flick must start momentum glide");
        assert!(d_lift.y < -10.0, "glide must carry smoothly on lift frame, got {d_lift:?}");

        let mut prev_mag = d_lift.y.abs();
        let mut glide_frames = 0;
        let mut last_nonzero = prev_mag;
        while s.gliding() && glide_frames < 600 {
            t += dt as f64;
            let d = run_step(&ctx, &mut s, t, dt, Vec::new());
            let mag = d.y.abs();
            assert!(mag <= prev_mag + 1e-4, "glide must decelerate monotonically");
            if mag > 0.0 {
                last_nonzero = mag;
            }
            prev_mag = mag;
            glide_frames += 1;
        }
        assert!(!s.gliding());
        assert!(glide_frames > 30, "glide should coast smoothly over many 120Hz frames");
        assert!(
            last_nonzero < 0.15,
            "glide must settle gently (< 0.15 pt/frame), ended at {last_nonzero}"
        );
    }

    #[test]
    fn ctrl_scroll_zooms_without_triggering_scroll_delta() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 60.0;
        let zoom_wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::CTRL,
        };
        let d = run_step(&ctx, &mut s, 0.0, dt, vec![zoom_wheel]);
        assert_eq!(d, Vec2::ZERO);
        assert!(!s.is_active());
    }

    #[test]
    fn coalesced_move_and_end_in_same_frame_starts_glide_cleanly() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let ptr = pos2(400.0, 400.0);

        let _ = run_step(
            &ctx,
            &mut s,
            0.0,
            dt,
            vec![
                Event::PointerMoved(ptr),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -10.0),
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        // Wayland coalesces final Move and End into one frame.
        let d_coalesced = run_step(
            &ctx,
            &mut s,
            dt as f64,
            dt,
            vec![
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -10.0),
                    phase: TouchPhase::Move,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::ZERO,
                    phase: TouchPhase::End,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!((d_coalesced.y - (-25.0)).abs() < 0.01);
        assert!(s.gliding(), "coalesced Move+End must still launch momentum glide");
        let d_next = run_step(&ctx, &mut s, (2.0 * dt) as f64, dt, Vec::new());
        assert!(d_next.y < -5.0, "glide must coast on next frame, got {d_next:?}");
    }

    #[test]
    fn zen_mode_cancels_active_touchpad_glide_immediately() {
        let ctx = Context::default();
        let mut s = SmoothScrolling::with(120.0, 2.5, true);
        let dt = 1.0 / 120.0;
        let ptr = pos2(400.0, 400.0);
        let _ = run_step(
            &ctx,
            &mut s,
            0.0,
            dt,
            vec![
                Event::PointerMoved(ptr),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: vec2(0.0, -12.0),
                    phase: TouchPhase::Start,
                    source: MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = run_step(
            &ctx,
            &mut s,
            dt as f64,
            dt,
            vec![Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: TouchPhase::End,
                source: MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(s.gliding(), "flick must start momentum glide");
        crate::motion::set_calm(true);
        let d = run_step(&ctx, &mut s, (2.0 * dt) as f64, dt, Vec::new());
        crate::motion::set_calm(false);
        assert_eq!(d, Vec2::ZERO, "enabling Zen Mode mid-glide must stop coasting immediately");
        assert!(!s.gliding());
    }
}
