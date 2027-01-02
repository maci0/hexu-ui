//! Vibe Mode: the agents as a record that plays their work, fullscreen and with voice input.
//!
//! Every agent has a groove. What it does becomes a note there, heard and seen when it passes the
//! needle, and gone after one turn. The music comes from [`crate::band`].

mod menu;
mod panel;
mod random;
mod sky;
mod speech;

pub(super) use menu::show as icon_menu;
pub use sky::set_target_format;

use crate::band::{Band, Load, MAX_VOLUME, Mood, Note, Seat, SoundStyle, TURN, Tally, Touch};
use crate::dictation::{DictationPhase, ListenMode};
use crate::display::head;
use crate::icons::Icon;
use crate::motion;
use crate::pane::{self, Pane};
use crate::protocol::{AgentPermissionRequest, AgentStatus, PermissionAnswer};
use crate::session::{recall, remember};
use crate::sound::{NO_PLAYER, Player};
use crate::state::{ActiveView, AppState, ConnectionState, TimelineRowKind, tool_label};
use crate::theme::{Palette, identity_color, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::tabs;
use crate::ui::timeline::{self, TimelineOpts};
use crate::ui::widgets::{
    ButtonKind, IconButton, MenuRow, TextButton, dialog_buttons, has_open_menu, menu_row,
    menu_separator, name_button, paint_focus_ring, paint_hover, paint_icon, paint_selection, paint_status_indicator,
    pulse_phase, selected_fill, show_message_line, toggle_switch, tooltip, truncated_galley, wrapped_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Id, Key, Layout, Margin, Mesh, Modifiers, Painter, Pos2, Rect,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use crate::time::{Duration, Instant};

const BANK_SIZE: usize = 10;
/// Max/min groove spacing (pt).
const GROOVE_GAP: (f32, f32) = (38.0, 18.0);
pub(super) const HUD_HEIGHT: f32 = 52.0;
/// Seconds without the pointer after which the controls fade.
const HUD_STAYS: f64 = 2.6;
const HUD_FADED: f32 = 0.12;
/// How long the explanation shows after opening.
const INTRO: f64 = 9.0;
const ECHO_STAYS: f64 = 2.6;
/// Space held longer than this sends when it is let go. A shorter tap leaves the microphone open.
const TAP: f64 = 0.35;
/// The microphone stays open for this long after that, since its sound arrives late.
const TAIL: f64 = 0.18;
/// A key answers a request only after its card was in view for this long.
const CARD_SEEN: f64 = 0.5;
/// Where the choices are kept across restarts.
const TASTE: &str = "vibe";
const ON_VINYL: Color32 = Color32::from_rgb(232, 234, 237);
const VINYL_BG: Color32 = Color32::from_rgb(4, 7, 13);
/// Fullscreen enter transition duration (s).
pub(super) const ENTER_DURATION: f64 = 0.55;
/// Fullscreen exit transition duration (s).
pub(super) const EXIT_DURATION: f64 = 0.65;
/// Minimize-to-dock transition duration (s).
pub(super) const MINIMIZE_DURATION: f64 = 0.50;
/// Restore-from-dock transition duration (s).
pub(super) const RESTORE_DURATION: f64 = 0.50;
/// Smooth music fade-out duration on exit (s).
pub(super) const AUDIO_FADE_OUT_DURATION: f64 = 0.75;
/// Smooth music fade-in duration when re-entering mid-fade (s).
pub(super) const AUDIO_FADE_IN_DURATION: f64 = 0.45;
/// Maximum elapsed time applied per fade tick so stalls never cut audio abruptly.
const MAX_FADE_DT: f64 = 0.1;
/// Size of the minimized footer dock orb control (pt).
const DOCK_ORB_SIZE: f32 = 24.0;

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) * 0.5 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FadeDir {
    In,
    Out,
}

#[derive(Clone, Copy, Debug)]
struct AudioFade {
    dir: FadeDir,
    /// Linear envelope progress in `0.0..=1.0` (0.0 = silent, 1.0 = full volume).
    progress: f64,
    last_time: Option<f64>,
    last_instant: Instant,
}

impl AudioFade {
    fn fade_in(progress: f64, now: f64) -> Self {
        Self {
            dir: FadeDir::In,
            progress: progress.clamp(0.0, 1.0),
            last_time: Some(now),
            last_instant: Instant::now(),
        }
    }

    fn fade_out(progress: f64, now: f64) -> Self {
        Self {
            dir: FadeDir::Out,
            progress: progress.clamp(0.0, 1.0),
            last_time: Some(now),
            last_instant: Instant::now(),
        }
    }

    fn gain(&self) -> f32 {
        smoothstep(self.progress as f32)
    }

    fn advance(&mut self, dt: f64) -> bool {
        let dt = dt.clamp(0.0, MAX_FADE_DT);
        match self.dir {
            FadeDir::In => {
                self.progress = (self.progress + dt / AUDIO_FADE_IN_DURATION).min(1.0);
                self.progress >= 1.0
            }
            FadeDir::Out => {
                self.progress = (self.progress - dt / AUDIO_FADE_OUT_DURATION).max(0.0);
                self.progress <= 0.0
            }
        }
    }

    fn tick_time(&mut self, now: f64) -> bool {
        let dt = self.last_time.map_or(0.0, |prev| (now - prev).clamp(0.0, MAX_FADE_DT));
        self.last_time = Some(now);
        self.last_instant = Instant::now();
        self.advance(dt)
    }

    fn tick_wall(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_instant).as_secs_f64();
        self.last_instant = now;
        self.advance(dt)
    }
}

struct FadingAudio {
    band: Arc<Band>,
    player: Option<Player>,
    fade: AudioFade,
    from_minimized: bool,
    mood: Mood,
}

#[derive(Clone, Copy, Debug)]
enum Transition {
    Enter {
        started: f64,
    },
    Minimize {
        started: f64,
        from_center: Pos2,
        from_radius: f32,
        bg: Color32,
        mood: Mood,
    },
    Restore {
        started: f64,
        from_center: Pos2,
        from_radius: f32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VibeLayout {
    /// The record or front panel, with the chosen agent's last words.
    #[default]
    Record,
    /// The conversation, with the microphone below.
    Stream,
}

/// What the user chose, for the next time.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Taste {
    mood: Mood,
    #[serde(default)]
    style: SoundStyle,
    #[serde(default)]
    random_style: bool,
    #[serde(default = "sync_default")]
    sync_resources: bool,
    layout: VibeLayout,
    #[serde(default)]
    potato: bool,
    muted: bool,
    volume: u8,
    hands_free: bool,
}

fn sync_default() -> bool {
    true
}

struct SentEcho {
    text: String,
    started: f64,
}

/// Bounded single-slot cache for `last_words` keyed on every input read.
struct LastWordsCache {
    agent_id: String,
    is_running: bool,
    row_id: u64,
    raw_window: String,
    value: String,
    #[cfg(test)]
    hits: usize,
}

pub struct VibeState {
    pub active: bool,
    /// Running in the background as a small dock orb while music keeps playing.
    pub minimized: bool,
    /// Whether the window was fullscreen before.
    pub was_fullscreen: bool,
    pub band: Arc<Band>,
    player: Option<Player>,
    /// Logical audio toggle (mirrors `player.is_some()` outside `cfg!(test)`).
    audio_enabled: bool,
    audio_fade: Option<AudioFade>,
    fading_out: Option<FadingAudio>,
    /// Working agents without a tab, whose entries the daemon also sends meanwhile.
    pub following: Vec<String>,
    layout: VibeLayout,
    potato: bool,
    typing: bool,
    typed: String,
    focus_typing: bool,
    /// The request on screen, and since when.
    card: Option<(String, f64)>,
    sky: sky::Sky,
    panel: Option<panel::Hardware>,
    held_dump: Option<(Groove, f64)>,
    sync_resources: bool,
    random: random::RandomStyle,
    next_sample: f64,
    last_frame: Option<Instant>,
    pointer: Option<Pos2>,
    pointer_moved: f64,
    hud_alpha: f32,
    /// Label rotation fraction (`0..=1`).
    turned: f32,
    /// The record stands still, since nobody works and it is empty.
    is_resting: bool,
    entered: f64,
    sent_echo: Option<SentEcho>,
    speech: speech::Speech,
    /// Since when Space is held to talk.
    held: Option<f64>,
    /// When the microphone closes after it was let go.
    ends: Option<f64>,
    exit_fade: Option<(f64, Color32)>,
    transition: Option<Transition>,
    /// Last painted screen rect of the minimized dock orb.
    dock_rect: Option<Rect>,
    orb_started: f64,
    /// Last painted center and radius of the fullscreen Vibe disc.
    last_record: Option<(Pos2, f32)>,
    last_words: Option<LastWordsCache>,
}

impl Default for VibeState {
    fn default() -> Self {
        Self::new()
    }
}

impl VibeState {
    pub fn new() -> Self {
        Self {
            active: false,
            minimized: false,
            was_fullscreen: false,
            band: Arc::default(),
            player: None,
            audio_enabled: false,
            audio_fade: None,
            fading_out: None,
            following: Vec::new(),
            layout: VibeLayout::Record,
            potato: false,
            typing: false,
            typed: String::new(),
            focus_typing: false,
            card: None,
            sky: sky::Sky::default(),
            panel: None,
            held_dump: None,
            sync_resources: sync_default(),
            random: random::RandomStyle::new(),
            next_sample: 0.0,
            last_frame: None,
            pointer: None,
            pointer_moved: 0.0,
            hud_alpha: 1.0,
            turned: 0.0,
            is_resting: false,
            entered: 0.0,
            sent_echo: None,
            speech: speech::Speech::default(),
            held: None,
            ends: None,
            exit_fade: None,
            transition: None,
            dock_rect: None,
            orb_started: 0.0,
            last_record: None,
            last_words: None,
        }
    }

    /// Whether Vibe Mode is active in fullscreen or minimized to the dock orb.
    pub fn is_running(&self) -> bool {
        self.active || self.minimized
    }

    /// Whether Vibe Mode is minimized to the dock orb.
    pub fn is_minimized(&self) -> bool {
        self.minimized
    }

    /// Whether the minimized dock orb should occupy its footer/bar slot.
    pub fn shows_dock_orb(&self) -> bool {
        self.minimized || (motion::is_on() && self.fading_out.as_ref().is_some_and(|f| f.from_minimized))
    }

    /// Records the screen rect of the Vibe toggle button so minimize flies straight into it.
    pub fn set_dock_rect(&mut self, rect: Rect) {
        self.dock_rect = Some(rect);
    }

    /// Current mood shown by the dock orb (including while fading out from minimized).
    pub fn dock_mood(&self) -> Mood {
        if self.minimized {
            self.band.mood()
        } else if let Some(fading) = &self.fading_out {
            fading.mood
        } else {
            self.band.mood()
        }
    }

    /// Whether an audio fade-in or fade-out envelope is currently running.
    pub fn is_fading_audio(&self) -> bool {
        self.audio_fade.is_some() || self.fading_out.is_some()
    }

    /// Whether a visual enter, minimize, or restore transition is currently running.
    pub fn is_transitioning(&self) -> bool {
        self.transition.is_some()
    }

    pub(super) fn is_sound_on(&self) -> bool {
        self.audio_enabled
    }

    /// Whether the plain panel is shown instead of the record. Zen Mode keeps to it.
    pub fn is_potato(&self) -> bool {
        self.potato || motion::is_calm()
    }

    /// Opens the view with the choices of the last time. Returns whether the microphone stays open.
    pub fn enter(&mut self, ctx: &egui::Context, animated: bool, docked: bool) -> bool {
        let now = ctx.input(|i| i.time);
        let prev_fading = self.fading_out.take();
        let dock_rect = self.dock_rect;
        let taste = recall::<Taste>(TASTE);
        let want_music = !taste.is_some_and(|taste| taste.muted);

        let (band, player, audio_enabled, audio_fade) = if let Some(prev) = prev_fading {
            if want_music {
                prev.band.clear_tally();
                let mut player = prev.player;
                if player.is_none() && !cfg!(test) {
                    player = Some(Player::start(Arc::clone(&prev.band)));
                }
                let fade = AudioFade::fade_in(prev.fade.progress, now);
                prev.band.set_fade(fade.gain());
                (prev.band, player, true, Some(fade))
            } else {
                drop(prev.player);
                (Arc::default(), None, false, None)
            }
        } else {
            (Arc::default(), None, false, None)
        };

        let transition = (animated && !docked).then_some(Transition::Enter { started: now });
        *self = Self {
            active: !docked,
            minimized: docked,
            was_fullscreen: ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
            band,
            player,
            audio_enabled,
            audio_fade,
            pointer_moved: now,
            entered: now,
            transition,
            dock_rect,
            ..Self::new()
        };
        if let Some(taste) = taste {
            self.layout = taste.layout;
            self.potato = taste.potato;
            self.band.set_mood(taste.mood);
            self.band.set_style(taste.style);
            if taste.random_style {
                self.random.enable();
            }
            self.sync_resources = taste.sync_resources;
            self.band.set_volume(taste.volume);
        }
        if want_music && !self.audio_enabled {
            self.band.set_fade(1.0);
            self.play(true);
        }
        if docked {
            self.orb_started = motion::now();
            ctx.request_repaint();
            return false;
        }
        // Keys must not reach the message box behind.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        ctx.request_repaint();
        taste.is_some_and(|taste| taste.hands_free)
    }

    /// Minimizes fullscreen Vibe Mode into the dock orb while keeping music playing.
    pub fn minimize(&mut self, ctx: &egui::Context, palette: &Palette, animated: bool) {
        if !self.active {
            return;
        }
        let now = ctx.input(|i| i.time);
        let screen = ctx.viewport_rect();
        let (from_center, from_radius) = self.last_record.unwrap_or_else(|| {
            let r = (screen.height().min(screen.width()) * 0.35).clamp(60.0, 260.0);
            (screen.center(), r)
        });
        let mood = self.band.mood();
        let bg = Colors::new(mood, palette).bg;
        if !self.was_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        self.active = false;
        self.minimized = true;
        self.orb_started = motion::now();
        self.typing = false;
        self.typed.clear();
        self.focus_typing = false;
        self.card = None;
        self.held = None;
        self.ends = None;
        self.held_dump = None;
        self.sent_echo = None;
        self.speech.drop_all();
        self.last_frame = None;
        self.exit_fade = None;
        self.transition = animated.then_some(Transition::Minimize {
            started: now,
            from_center,
            from_radius,
            bg,
            mood,
        });
        ctx.request_repaint();
    }

    /// Reopens minimized Vibe Mode in fullscreen without restarting audio playback.
    pub fn restore(&mut self, ctx: &egui::Context, animated: bool) -> bool {
        if !self.minimized {
            return false;
        }
        let now = ctx.input(|i| i.time);
        let screen = ctx.viewport_rect();
        let from = self.dock_rect.unwrap_or_else(|| default_dock_rect(screen));
        self.was_fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        self.minimized = false;
        self.active = true;
        self.pointer_moved = now;
        self.last_frame = None;
        self.exit_fade = None;
        self.transition = animated.then_some(Transition::Restore {
            started: now,
            from_center: from.center(),
            from_radius: (from.width() * 0.375).max(8.0),
        });
        // Keys must not reach the message box behind.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        ctx.request_repaint();
        recall::<Taste>(TASTE).is_some_and(|taste| taste.hands_free)
    }

    pub fn tracks_resources(&self) -> bool {
        self.is_running()
            && self.sync_resources
            && self.player.is_some()
            && self.band.style() != SoundStyle::Classic
            && self.band.volume() > 0
            && self.band.is_busy()
    }

    pub fn exit(&mut self, ctx: &egui::Context, palette: &Palette, animated: bool) {
        let now = ctx.input(|i| i.time);
        let was_fullscreen_vibe = self.active;
        let from_minimized = self.minimized;
        let mood = self.band.mood();
        let dock_rect = self.dock_rect;
        let exit_fade = (was_fullscreen_vibe && animated).then(|| (now, Colors::new(mood, palette).bg));
        if was_fullscreen_vibe && !self.was_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }

        let current_progress = self.audio_fade.map_or(1.0, |f| f.progress);
        self.random.disable();
        self.band.clear_pending_style();
        let fading_out = if (self.audio_enabled || self.player.is_some()) && current_progress > 0.0 {
            let band = Arc::clone(&self.band);
            let player = self.player.take();
            let fade = AudioFade::fade_out(current_progress, now);
            band.set_fade(fade.gain());
            Some(FadingAudio { band, player, fade, from_minimized, mood })
        } else {
            None
        };

        *self = Self { exit_fade, fading_out, dock_rect, orb_started: self.orb_started, ..Self::new() };
        ctx.request_repaint();
    }

    /// Advances smooth audio fade-in / fade-out envelopes. Returns `true` if dock orb visibility changed.
    pub fn tick_audio(&mut self, now: f64) -> bool {
        if let Some(fade) = &mut self.audio_fade {
            let done = fade.tick_time(now);
            self.band.set_fade(fade.gain());
            if done {
                self.band.set_fade(1.0);
                self.audio_fade = None;
            }
        }
        let mut orb_changed = false;
        if let Some(fading) = &mut self.fading_out {
            let done = fading.fade.tick_time(now);
            fading.band.set_fade(fading.fade.gain());
            if done {
                fading.band.set_fade(0.0);
                orb_changed = fading.from_minimized;
                self.fading_out = None;
            }
        }
        orb_changed
    }

    /// Advances an outgoing audio fade using wall-clock elapsed time while the window is hidden.
    pub fn tick_hidden(&mut self) {
        if let Some(fading) = &mut self.fading_out {
            let done = fading.fade.tick_wall();
            fading.band.set_fade(fading.fade.gain());
            if done {
                fading.band.set_fade(0.0);
                self.fading_out = None;
            }
        }
    }

    pub(crate) fn is_exiting(&self) -> bool {
        self.exit_fade.is_some()
    }

    pub(super) fn exit_cover(&mut self, now: f64, animated: bool) -> Option<Color32> {
        let (started, color) = self.exit_fade?;
        let progress = ((now - started) / EXIT_DURATION).clamp(0.0, 1.0) as f32;
        if !animated || progress >= 1.0 {
            self.exit_fade = None;
            return None;
        }
        let alpha = 1.0 - smoothstep(progress);
        Some(color.gamma_multiply(alpha))
    }

    /// Toggles audio (record spins regardless).
    fn play(&mut self, on: bool) {
        self.audio_enabled = on;
        // Tests run this too, and must not make a sound.
        if on {
            if self.player.is_none() && !cfg!(test) {
                self.player = Some(Player::start(Arc::clone(&self.band)));
            }
        } else {
            self.random.pause();
            self.band.clear_pending_style();
            self.player = None;
            self.audio_fade = None;
        }
    }

    /// Advances Random style rotation when Vibe Mode is running and audio is active.
    /// Returns `(switched, next_wakeup_secs)`.
    fn tick_random(&mut self, now: f64) -> (bool, Option<f64>) {
        let playing = self.is_running() && self.is_sound_on() && self.band.volume() > 0;
        if !playing {
            if self.random.pause() {
                self.band.clear_pending_style();
            }
            return (false, None);
        }
        if !self.random.is_enabled() {
            return (false, None);
        }
        if let Some((target, _)) = self.random.pending()
            && self.band.style() == target
        {
            let next_secs = self.random.finish_pending(now);
            self.next_sample = 0.0;
            return (true, Some(next_secs));
        }
        let current = self.band.style();
        let band = Arc::clone(&self.band);
        match self.random.tick(now, true, current, |target| band.schedule_style(target)) {
            random::RandomTick::Idle => (false, None),
            random::RandomTick::Wait(secs) => (false, Some(secs)),
            random::RandomTick::Switch { style, next_secs } => {
                if self.band.style() != style {
                    self.band.set_style(style);
                }
                self.next_sample = 0.0;
                (true, Some(next_secs))
            }
        }
    }

    fn show_sent(&mut self, text: impl Into<String>, now: f64) {
        self.sent_echo = Some(SentEcho { text: text.into(), started: now });
    }
}

/// What was done, such as "3 edits, 1 command".
pub fn summary(tally: Tally) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let parts = [
        count(tally.edits, "edit", "edits"),
        count(tally.runs, "command", "commands"),
        count(tally.looks, "lookup", "lookups"),
        count(tally.finished, "turn finished", "turns finished"),
        count(tally.failed, "agent failed", "agents failed"),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Colors {
    mood: Mood,
    bg: Color32,
    /// The middle of the record, and the needle.
    label: Color32,
    /// Contrast-checked mood accent for HUD chrome and focus cues on `bg`.
    accent: Color32,
    on_label: Color32,
    glass: Color32,
    text: Color32,
    muted: Color32,
}

impl Colors {
    fn new(mood: Mood, p: &Palette) -> Self {
        let rgb = Color32::from_rgb;
        let (mut bg, label) = match (mood, p.dark) {
            (Mood::Aurora, true) => (rgb(2, 5, 15), rgb(110, 226, 184)),
            (Mood::Aurora, false) => (rgb(238, 245, 243), rgb(92, 205, 168)),
            (Mood::Ember, true) => (rgb(13, 4, 10), rgb(245, 158, 92)),
            (Mood::Ember, false) => (rgb(251, 245, 238), rgb(240, 142, 78)),
            (Mood::Mono, true) => (rgb(4, 5, 8), rgb(214, 216, 220)),
            (Mood::Mono, false) => (p.surface0, rgb(206, 208, 212)),
        };
        if p.high_contrast || p.eink {
            bg = p.surface0;
        }
        let surface = p.on_own_surface().surface1;
        let alpha = if p.high_contrast || p.eink { 255 } else if p.dark { 235 } else { 242 };
        Self {
            mood,
            bg,
            label,
            accent: p.status_text(label, bg),
            on_label: rgb(16, 20, 22),
            glass: Color32::from_rgba_unmultiplied(surface.r(), surface.g(), surface.b(), alpha),
            text: p.status_text(p.foreground, bg),
            muted: p.status_text(p.foreground_muted, bg),
        }
    }
}

/// Adapts theme focus and status colors for controls painted over the always-dark vinyl/trim.
fn vinyl_palette(p: &Palette) -> Palette {
    let border_focus = if p.dark && crate::theme::contrast(VINYL_BG.blend(p.border_focus), VINYL_BG) >= 3.0 {
        p.border_focus
    } else {
        ON_VINYL
    };
    Palette {
        dark: true,
        foreground: ON_VINYL,
        foreground_muted: ON_VINYL.gamma_multiply(0.72),
        border_focus,
        dot_running: p.status_text(p.dot_running, VINYL_BG),
        dot_warning: p.status_text(p.dot_warning, VINYL_BG),
        dot_rate_limit: p.status_text(p.dot_rate_limit, VINYL_BG),
        dot_danger: p.status_text(p.dot_danger, VINYL_BG),
        dot_success: p.status_text(p.dot_success, VINYL_BG),
        dot_idle: p.status_text(p.dot_idle, VINYL_BG),
        ..*p
    }
}

/// Adapts status dot colors for marks painted directly over the Vibe backdrop `bg`.
fn backdrop_palette(p: &Palette, bg: Color32) -> Palette {
    Palette {
        dot_warning: p.status_text(p.dot_warning, bg),
        dot_danger: p.status_text(p.dot_danger, bg),
        dot_success: p.status_text(p.dot_success, bg),
        ..*p
    }
}

// ---------------------------------------------------------------------------
// Voice commands
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceCommand {
    Leave,
    Minimize,
    StopAgent,
    Record,
    Stream,
    NextMood,
    RandomStyle,
    Sound(bool),
    NextAgent,
    Answer(bool),
}

/// Takes only what is a command as a whole, so that no message is mistaken for one.
fn voice_command(text: &str, has_request: bool) -> Option<VoiceCommand> {
    let said = text.trim().trim_end_matches(['.', '!', '?', ',']).to_ascii_lowercase();
    Some(match said.as_str() {
        "exit vibe mode" | "leave vibe mode" | "quit vibe mode" | "close vibe mode" => VoiceCommand::Leave,
        "minimize vibe mode" => VoiceCommand::Minimize,
        "stop agent" | "cancel agent" => VoiceCommand::StopAgent,
        "show the record" | "show record" => VoiceCommand::Record,
        "show the conversation" | "show conversation" => VoiceCommand::Stream,
        "next mood" | "change the mood" => VoiceCommand::NextMood,
        "random music" | "random style" | "random sound style" | "shuffle music" | "shuffle style"
        | "shuffle sound style" => VoiceCommand::RandomStyle,
        "music off" | "stop the music" => VoiceCommand::Sound(false),
        "music on" | "play the music" => VoiceCommand::Sound(true),
        "next agent" => VoiceCommand::NextAgent,
        "approve" | "allow" | "approve request" if has_request => VoiceCommand::Answer(true),
        "deny" | "reject" | "deny request" if has_request => VoiceCommand::Answer(false),
        _ => return None,
    })
}

/// Runs a spoken command, or sends what was said to the chosen agent.
pub fn handle_final_transcript(ctx: &egui::Context, state: &mut AppState, text: String, now: f64) {
    let command = voice_command(&text, waiting_request(state).is_some());
    if command.is_some() || state.selected_agent_id.is_some() {
        state.vibe.speech.finish(&text, now);
    } else {
        state.vibe.speech.drop_all();
    }
    let Some(command) = command else {
        send(state, text, now);
        return;
    };
    match command {
        VoiceCommand::Leave => state.exit_vibe_mode(ctx),
        VoiceCommand::Minimize => state.minimize_vibe_mode(ctx),
        VoiceCommand::StopAgent => {
            if let Some(id) = state.selected_agent_id.clone() {
                state.stop_agent(id);
                state.vibe.show_sent("Stopped", now);
            }
        }
        VoiceCommand::Record => set_layout(state, VibeLayout::Record),
        VoiceCommand::Stream => set_layout(state, VibeLayout::Stream),
        VoiceCommand::NextMood => next_mood(state),
        VoiceCommand::RandomStyle => {
            choose_random_style(state, now);
            state.vibe.show_sent(format!("Random · {}", state.vibe.band.style().label()), now);
        }
        VoiceCommand::Sound(on) => set_sound(state, on),
        VoiceCommand::NextAgent => step_agent(state, 1),
        VoiceCommand::Answer(allow) => {
            answer_request(state, allow);
            state.vibe.show_sent(if allow { "Approved" } else { "Denied" }, now);
        }
    }
}

fn send(state: &mut AppState, text: String, now: f64) {
    match state.selected_agent_id.clone() {
        Some(agent_id) => {
            state.vibe.show_sent(text.clone(), now);
            state.send_prompt_to_agent(agent_id, text);
        }
        None => state.show_toast(Toast::warning("Choose an agent first").detail(format!("You said: {text}"))),
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

fn current_taste(state: &AppState) -> Taste {
    let vibe = &state.vibe;
    Taste {
        mood: vibe.band.mood(),
        style: vibe.band.style(),
        random_style: vibe.random.is_enabled(),
        sync_resources: vibe.sync_resources,
        layout: vibe.layout,
        potato: vibe.potato,
        muted: !vibe.is_sound_on(),
        volume: vibe.band.volume(),
        hands_free: state.dictation.listen_mode == ListenMode::HandsFree,
    }
}

fn keep_taste(state: &AppState) {
    remember(TASTE, current_taste(state));
}

fn set_layout(state: &mut AppState, layout: VibeLayout) {
    state.vibe.layout = layout;
    keep_taste(state);
}

fn toggle_layout(state: &mut AppState) {
    let next = match state.vibe.layout {
        VibeLayout::Record => VibeLayout::Stream,
        VibeLayout::Stream => VibeLayout::Record,
    };
    set_layout(state, next);
}

fn toggle_potato(state: &mut AppState) {
    if motion::is_calm() {
        return state.show_toast(Toast::note("Zen Mode keeps Potato mode on"));
    }
    state.vibe.potato = !state.vibe.potato;
    state.vibe.held_dump = None;
    if state.vibe.is_potato() {
        state.vibe.sky = sky::Sky::default();
    }
    keep_taste(state);
}

fn next_mood(state: &mut AppState) {
    let mood = state.vibe.band.mood().next();
    state.vibe.band.set_mood(mood);
    keep_taste(state);
}

fn choose_style(state: &mut AppState, style: SoundStyle, now: f64) {
    state.vibe.random.disable();
    state.vibe.band.set_style(style);
    state.vibe.next_sample = 0.0;
    state.vibe.pointer_moved = now;
    keep_taste(state);
}

fn choose_random_style(state: &mut AppState, now: f64) {
    state.vibe.band.clear_pending_style();
    state.vibe.random.enable();
    state.vibe.pointer_moved = now;
    keep_taste(state);
}

fn tick_random_style(ctx: &egui::Context, state: &mut AppState, now: f64) {
    let (switched, wait) = state.vibe.tick_random(now);
    if switched {
        keep_taste(state);
        ctx.request_repaint();
    }
    if let Some(secs) = wait {
        ctx.request_repaint_after(Duration::from_secs_f64(secs.max(0.05)));
    }
}

pub(crate) fn manager_options(
    state: &mut AppState,
    ctx: &egui::Context,
    options: &serde_json::Value,
) -> Result<serde_json::Value, &'static str> {
    if !state.vibe.active && !state.vibe.minimized {
        return Err("Open Vibe Mode first.");
    }
    let music_style = match options.get("musicStyle") {
        Some(serde_json::Value::String(name)) if name == "Random" => Some(None),
        Some(serde_json::Value::String(name)) => Some(Some(
            SoundStyle::ALL
                .into_iter()
                .find(|style| style.label() == name)
                .ok_or("Unknown music style.")?,
        )),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("Unknown music style."),
    };
    let mood = match options.get("mood") {
        Some(serde_json::Value::String(name)) => Some(
            Mood::ALL
                .into_iter()
                .find(|mood| mood.label().eq_ignore_ascii_case(name))
                .ok_or("Unknown Vibe mood.")?,
        ),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("Unknown Vibe mood."),
    };
    let layout = match options.get("layout") {
        Some(serde_json::Value::String(name)) => Some(match name.trim().to_ascii_lowercase().as_str() {
            "record" => VibeLayout::Record,
            "stream" | "conversation" => VibeLayout::Stream,
            _ => return Err("Unknown Vibe layout."),
        }),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("Unknown Vibe layout."),
    };
    let sound = match options.get("sound") {
        Some(serde_json::Value::Bool(on)) => Some(*on),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("sound expects a boolean."),
    };
    let volume = match options.get("volume") {
        Some(serde_json::Value::Number(num)) => {
            let v = num
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .filter(|&v| v <= MAX_VOLUME)
                .ok_or("Volume must be an integer between 0 and 10.")?;
            Some(v)
        }
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("Volume must be an integer between 0 and 10."),
    };
    let hands_free = match options.get("handsFree") {
        Some(serde_json::Value::Bool(on)) => Some(*on),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("handsFree expects a boolean."),
    };
    let sync = match options.get("syncResources") {
        Some(serde_json::Value::Bool(on)) => Some(*on),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("syncResources expects a boolean."),
    };
    let potato = match options.get("potato") {
        Some(serde_json::Value::Bool(on)) => Some(*on),
        Some(serde_json::Value::Null) | None => None,
        Some(_) => return Err("potato expects a boolean."),
    };
    if potato == Some(false) && motion::is_calm() {
        return Err("Zen Mode keeps Potato mode on.");
    }
    let is_classic_target = match music_style {
        Some(None) => false,
        Some(Some(style)) => style == SoundStyle::Classic,
        None => !state.vibe.random.is_enabled() && state.vibe.band.style() == SoundStyle::Classic,
    };
    if sync == Some(true) && is_classic_target {
        return Err("Classic style uses the original mix.");
    }
    let now = ctx.input(|input| input.time);
    match music_style {
        Some(None) => choose_random_style(state, now),
        Some(Some(style)) => choose_style(state, style, now),
        None => {}
    }
    if let Some(mood) = mood {
        state.vibe.band.set_mood(mood);
        keep_taste(state);
    }
    if let Some(layout) = layout {
        set_layout(state, layout);
    }
    if let Some(sound) = sound {
        set_sound(state, sound);
    }
    if let Some(volume) = volume {
        state.vibe.band.set_volume(volume);
        if volume == 0 {
            state.vibe.random.pause();
            state.vibe.band.clear_pending_style();
        }
        keep_taste(state);
    }
    if let Some(hands_free) = hands_free {
        let is_hands_free = state.dictation.listen_mode == ListenMode::HandsFree;
        if hands_free != is_hands_free {
            if state.vibe.active {
                toggle_hands_free(ctx, state);
            } else {
                state.dictation.listen_mode = state.dictation.listen_mode.toggle();
                keep_taste(state);
            }
        }
    }
    if let Some(sync) = sync {
        state.vibe.sync_resources = sync;
        state.vibe.next_sample = 0.0;
        keep_taste(state);
    }
    if potato.is_some_and(|potato| potato != state.vibe.potato) && !motion::is_calm() {
        toggle_potato(state);
    }
    let current = state.vibe.band.style().label();
    let selected = if state.vibe.random.is_enabled() { "Random" } else { current };
    let available_styles: Vec<&'static str> = SoundStyle::ALL
        .into_iter()
        .map(SoundStyle::label)
        .chain(std::iter::once("Random"))
        .collect();
    let available_moods: Vec<&'static str> = Mood::ALL.into_iter().map(Mood::label).collect();
    let layout_key = match state.vibe.layout {
        VibeLayout::Record => "record",
        VibeLayout::Stream => "stream",
    };
    Ok(serde_json::json!({
        "musicStyle": selected,
        "currentStyle": current,
        "availableStyles": available_styles,
        "mood": state.vibe.band.mood().label(),
        "availableMoods": available_moods,
        "layout": layout_key,
        "sound": state.vibe.is_sound_on(),
        "volume": state.vibe.band.volume(),
        "maxVolume": MAX_VOLUME,
        "handsFree": state.dictation.listen_mode == ListenMode::HandsFree,
        "syncResources": state.vibe.sync_resources,
        "potato": state.vibe.is_potato(),
        "active": state.vibe.active,
        "minimized": state.vibe.minimized,
    }))
}

pub(crate) fn manager_next_question(state: &mut AppState) -> Result<serde_json::Value, &'static str> {
    if !state.vibe.active {
        return Err("Open Vibe Mode first.");
    }
    let (id, _) = asking(state).ok_or("No other agent waiting for input.")?;
    state.select_agent(id.clone());
    Ok(serde_json::json!({"agentId":id}))
}

fn set_sound(state: &mut AppState, on: bool) {
    if on != state.vibe.is_sound_on() {
        state.vibe.play(on);
        keep_taste(state);
    }
}

fn change_volume(state: &mut AppState, by: i8, now: f64) {
    let volume = state.vibe.band.volume().saturating_add_signed(by).min(MAX_VOLUME);
    state.vibe.band.set_volume(volume);
    if volume == 0 {
        state.vibe.random.pause();
        state.vibe.band.clear_pending_style();
    }
    state.vibe.show_sent(format!("Volume {volume} of {MAX_VOLUME}"), now);
    keep_taste(state);
}

fn toggle_hands_free(ctx: &egui::Context, state: &mut AppState) {
    let actions = state.dictation.stop_all();
    state.apply_dictation_actions(ctx, actions);
    state.dictation.listen_mode = state.dictation.listen_mode.toggle();
    if state.dictation.listen_mode == ListenMode::HandsFree {
        state.dictation.start_mic(Some(ctx.clone()));
    }
    keep_taste(state);
}

fn talk(ctx: &egui::Context, state: &mut AppState) {
    state.vibe.ends = None;
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let actions = state.dictation.toggle_primary_action(Some(ctx.clone()), connected);
    state.apply_dictation_actions(ctx, actions);
}

/// Ends the message once Space is let go, unless that was only a tap.
fn release_talk(ctx: &egui::Context, state: &mut AppState, now: f64) {
    if let Some(since) = state.vibe.held
        && !ctx.input(|i| i.key_down(Key::Space))
    {
        state.vibe.held = None;
        if now - since > TAP && state.dictation.is_recording() {
            state.vibe.speech.launch(now);
            state.vibe.ends = Some(now + TAIL);
        }
    }
    if state.vibe.ends.is_some_and(|at| now >= at) {
        state.vibe.ends = None;
        state.finish_dictation(ctx);
    }
}

/// Chooses the next agent on the record, or the next tab when there is only one.
fn step_agent(state: &mut AppState, by: isize) {
    let ids: Vec<String> = grooves(state).into_iter().map(|groove| groove.id).collect();
    if ids.len() < 2 {
        tabs::step_tab(state, by);
        return;
    }
    let at = ids.iter().position(|id| Some(id) == state.selected_agent_id.as_ref());
    let next = at.map_or(0, |at| (at as isize + by).rem_euclid(ids.len() as isize) as usize);
    state.select_agent(ids[next].clone());
}

fn bank_start(all: &[Groove], selected: Option<&str>) -> usize {
    let index = all.iter().position(|g| Some(g.id.as_str()) == selected).unwrap_or(0);
    index / BANK_SIZE * BANK_SIZE
}

fn adjacent_bank(all: &[Groove], start: usize, by: isize) -> &Groove {
    let count = all.len().div_ceil(BANK_SIZE);
    let bank = (start / BANK_SIZE) as isize + by;
    &all[bank.rem_euclid(count as isize) as usize * BANK_SIZE]
}

/// The first request of the chosen agent that needs no more than a yes or no.
fn waiting_request(state: &AppState) -> Option<(&str, &AgentPermissionRequest)> {
    let id = state.selected_agent_id.as_deref()?;
    let request = state.agents.get(id)?.snapshot.pending_permissions.as_deref()?.first()?;
    request.auto_approve_answer().is_some().then_some((id, request))
}

/// First other agent awaiting input, and its title.
fn asking(state: &AppState) -> Option<(String, String)> {
    state.vibe.band.seats().into_iter().find_map(|seat| {
        let snapshot = &state.agents.get(&seat.id)?.snapshot;
        let request = snapshot.pending_permissions.as_deref()?.first()?;
        // YOLO mode answers the others by itself.
        let waits = !state.yolo_mode || request.auto_approve_answer().is_none();
        let is_chosen = state.selected_agent_id.as_ref() == Some(&seat.id);
        (waits && !is_chosen).then(|| (seat.id, snapshot.display_title().to_owned()))
    })
}

fn answer_request(state: &mut AppState, allow: bool) {
    let Some((agent_id, request)) = waiting_request(state) else {
        return;
    };
    let answer = if allow {
        request.auto_approve_answer()
    } else {
        Some(PermissionAnswer::Deny { action_id: None, message: None })
    };
    let (agent_id, request_id) = (agent_id.to_owned(), request.id.clone());
    if let Some(answer) = answer {
        state.respond_permission(&agent_id, &request_id, answer);
    }
}

/// Has the daemon send what all working agents do, not only those with a tab.
fn follow_working(state: &mut AppState) {
    let mut working: Vec<String> = state
        .agents
        .iter()
        .filter(|(id, agent)| {
            (agent.snapshot.is_running() || agent.snapshot.has_pending_permissions())
                && !state.open_tabs.contains(id)
        })
        .map(|(id, _)| id.clone())
        .collect();
    working.sort_unstable();
    if working != state.vibe.following {
        state.vibe.following = working;
        state.subscribe_timelines();
    }
}

fn take_keys(ctx: &egui::Context, state: &mut AppState, now: f64) {
    enum Act {
        Leave,
        Minimize,
        Zen,
        CloseTyping,
        CancelTalk,
        Talk,
        SendTalk,
        Mood,
        Style,
        Layout,
        Potato,
        HandsFree,
        Sound,
        Volume(i8),
        Type,
        Answer(bool),
        OpenQuestion,
        Agent(isize),
        Bank(isize),
        Asking,
    }
    if state.manager.dictation.open {
        return;
    }
    release_talk(ctx, state, now);
    if state.yolo_confirm_open || menu::hud_open(ctx) {
        return;
    }
    if egui::Popup::is_id_open(ctx, Id::unique("vibe_styles")) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            egui::Popup::close_id(ctx, Id::unique("vibe_styles"));
        }
        return;
    }
    let typing = state.vibe.typing;
    let recording = state.dictation.is_recording();
    let seen = state.vibe.card.as_ref().filter(|(_, since)| now - since > CARD_SEEN).map(|(id, _)| id.as_str());
    let request = waiting_request(state).map(|(_, request)| request.id.as_str());
    let can_answer = seen.is_some() && seen == request;
    let can_open = seen.is_some() && request.is_none() && state.vibe.layout == VibeLayout::Record;
    let act = ctx.input_mut(|i| {
        // A held Space repeats, and must neither end the message nor press what has the focus.
        let is_repeat = |event: &egui::Event| matches!(event, egui::Event::Key { key: Key::Space, repeat: true, .. });
        if !typing {
            i.events.retain(|event| !is_repeat(event));
        }
        let mut pressed = |modifiers: Modifiers, key: Key| i.consume_key(modifiers, key);
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::J) {
            return Some(Act::Leave);
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::H) {
            return Some(Act::Zen);
        }
        if pressed(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
            return Some(Act::Agent(-1));
        }
        if pressed(Modifiers::CTRL, Key::Tab) {
            return Some(Act::Agent(1));
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            return Some(match (typing, recording || state.dictation.is_transcribing()) {
                (true, _) => Act::CloseTyping,
                (_, true) => Act::CancelTalk,
                _ => Act::Leave,
            });
        }
        if typing {
            return None;
        }
        if state.vibe.layout == VibeLayout::Record {
            if pressed(Modifiers::NONE, Key::PageUp) {
                return Some(Act::Bank(-1));
            }
            if pressed(Modifiers::NONE, Key::PageDown) {
                return Some(Act::Bank(1));
            }
        }
        let keys = [
            (Key::Space, Act::Talk),
            (Key::V, Act::Mood),
            (Key::S, Act::Style),
            (Key::T, Act::Layout),
            (Key::P, Act::Potato),
            (Key::H, Act::HandsFree),
            (Key::M, Act::Sound),
            (Key::ArrowUp, Act::Volume(1)),
            (Key::ArrowDown, Act::Volume(-1)),
            (Key::Slash, Act::Type),
            (Key::OpenBracket, Act::Agent(-1)),
            (Key::CloseBracket, Act::Agent(1)),
            (Key::J, Act::Asking),
            (Key::Minus, Act::Minimize),
        ];
        if recording && pressed(Modifiers::NONE, Key::Enter) {
            return Some(Act::SendTalk);
        }
        if can_answer {
            if pressed(Modifiers::NONE, Key::Y) || pressed(Modifiers::NONE, Key::Enter) {
                return Some(Act::Answer(true));
            }
            if pressed(Modifiers::NONE, Key::N) {
                return Some(Act::Answer(false));
            }
        }
        if can_open && pressed(Modifiers::NONE, Key::Enter) {
            return Some(Act::OpenQuestion);
        }
        keys.into_iter().find_map(|(key, act)| pressed(Modifiers::NONE, key).then_some(act))
    });
    match act {
        None => {}
        Some(Act::Leave) => state.exit_vibe_mode(ctx),
        Some(Act::Minimize) => state.minimize_vibe_mode(ctx),
        Some(Act::Zen) => state.toggle_zen_mode(ctx),
        Some(Act::CloseTyping) => {
            state.vibe.typing = false;
            state.vibe.typed.clear();
        }
        Some(Act::CancelTalk) => {
            (state.vibe.held, state.vibe.ends) = (None, None);
            state.vibe.speech.drop_all();
            state.cancel_dictation(ctx);
        }
        Some(Act::Talk) => {
            talk(ctx, state);
            let holds = state.dictation.is_recording() && state.dictation.listen_mode == ListenMode::TapToTalk;
            state.vibe.held = holds.then_some(now);
        }
        Some(Act::SendTalk) => state.finish_dictation(ctx),
        Some(Act::Mood) => next_mood(state),
        Some(Act::Style) => {
            let current = state.vibe.band.style();
            let next = (current as usize + 1) % SoundStyle::ALL.len();
            choose_style(state, SoundStyle::ALL[next], now);
        }
        Some(Act::Layout) => toggle_layout(state),
        Some(Act::Potato) => toggle_potato(state),
        Some(Act::HandsFree) => toggle_hands_free(ctx, state),
        Some(Act::Sound) => set_sound(state, !state.vibe.is_sound_on()),
        Some(Act::Volume(by)) => change_volume(state, by, now),
        Some(Act::Type) => (state.vibe.typing, state.vibe.focus_typing) = (true, true),
        Some(Act::Answer(allow)) => answer_request(state, allow),
        Some(Act::OpenQuestion) => set_layout(state, VibeLayout::Stream),
        Some(Act::Agent(by)) => step_agent(state, by),
        Some(Act::Bank(by)) => {
            let all = grooves(state);
            if all.len() > BANK_SIZE {
                let start = bank_start(&all, state.selected_agent_id.as_deref());
                state.select_agent(adjacent_bank(&all, start, by).id.clone());
            }
        }
        Some(Act::Asking) => {
            if let Some((id, _)) = asking(state) {
                state.select_agent(id);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

pub fn render_vibe_mode(ui: &mut Ui, state: &mut AppState) {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let frame = Instant::now();
    let dt = state
        .vibe
        .last_frame
        .map_or(1.0 / 60.0, |before| frame.saturating_duration_since(before).as_secs_f32())
        .clamp(0.001, 0.1);
    state.vibe.last_frame = Some(frame);
    state.active_view = ActiveView::Conversation;

    let connected = matches!(state.connection, ConnectionState::Connected(_));
    // Loudspeakers must not pass for the user's voice.
    state.dictation.playback = state.vibe.band.level();
    if !state.manager.dictation.open {
        let actions = state.dictation.poll(dt, connected);
        state.apply_dictation_actions(&ctx, actions);
    }
    state.vibe.band.hush(state.dictation.is_recording());
    if !state.manager.dictation.open
        && state.vibe.speech.hear(&state.dictation, now, state.vibe.is_potato())
        && let Some(echo) = &mut state.vibe.sent_echo
    {
        // It takes the place of the words once they have arrived.
        echo.started = now;
    }
    follow_working(state);
    tick_random_style(&ctx, state, now);
    if now >= state.vibe.next_sample || state.processes.has_pending() {
        state.vibe.next_sample = now + 1.0;
        state.poll_processes(&ctx);
        let monitor = &state.processes;
        let load = monitor
            .history
            .back()
            .filter(|_| state.vibe.tracks_resources() && monitor.is_active())
            .map(|&sample| Load::from_sample(sample, monitor.snapshot.cores, monitor.snapshot.total_memory))
            .unwrap_or_default();
        state.vibe.band.set_load(load);
    }

    let pointer = ctx.input(|i| i.pointer.hover_pos());
    if pointer.is_some() && pointer != state.vibe.pointer {
        (state.vibe.pointer, state.vibe.pointer_moved) = (pointer, now);
    }
    let screen = ctx.viewport_rect();
    let hud_id = Id::unique("vibe_hud");
    let hud_focused = ctx.memory(|m| {
        m.focused().is_some_and(|focused| {
            focused == Id::unique("vibe_potato")
                || focused == Id::unique("vibe_style_button")
                || [
                    "yolo_badge",
                    "Previous agent",
                    "Next agent",
                    "leave",
                    "minimize",
                    "type",
                    "hands_free",
                    "sound",
                    "mood",
                    "layout",
                    "yolo",
                ]
                .into_iter()
                .any(|name| focused == hud_id.with(name))
        })
    });
    let on_hud = pointer.is_some_and(|pos| pos.y < screen.top() + HUD_HEIGHT)
        || menu::hud_open(&ctx)
        || hud_focused
        || egui::Popup::is_id_open(&ctx, Id::unique("vibe_styles"));
    let is_still = now - state.vibe.pointer_moved > HUD_STAYS;
    let hud = if on_hud || !is_still || state.vibe.typing { 1.0 } else { HUD_FADED };
    let step = if motion::is_on() { (dt * 6.5).min(1.0) } else { 1.0 };
    state.vibe.hud_alpha += (hud - state.vibe.hud_alpha) * step;
    if !state.vibe.is_potato() {
        turn(&mut state.vibe);
    }
    if state.vibe.sent_echo.as_ref().is_some_and(|echo| now - echo.started > ECHO_STAYS) {
        state.vibe.sent_echo = None;
    }

    if state.vibe.active {
        take_keys(&ctx, state, now);
    }
    if !state.vibe.active {
        return;
    }

    let p = state.palette;
    let c = Colors::new(state.vibe.band.mood(), &p);
    let enter_scale = match state.vibe.transition {
        Some(Transition::Enter { started }) if motion::is_on() => {
            let t = ((now - started) / ENTER_DURATION).clamp(0.0, 1.0) as f32;
            0.86 + 0.14 * ease_out_cubic(t)
        }
        _ => 1.0,
    };
    let counter = if state.frame_stats.show_hud {
        super::frame_stats::counter_rect(screen, ctx.pixels_per_point())
    } else {
        Rect::NOTHING
    };
    let mut record_geom = None;
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(c.bg)).show(ui, |ui| {
        let rect = ui.max_rect();
        let caption_h = ui_row(148.0).min((rect.height() - HUD_HEIGHT - 80.0).max(80.0));
        let stage = Rect::from_min_max(
            rect.min + Vec2::new(0.0, HUD_HEIGHT),
            Pos2::new(rect.right(), (rect.bottom() - caption_h).max(rect.top() + HUD_HEIGHT + 80.0)),
        );
        match state.vibe.layout {
            VibeLayout::Record => {
                let base_radius = (stage.height().min(stage.width() - 48.0) * 0.5 - 14.0).clamp(60.0, 460.0);
                let radius = (base_radius * enter_scale).max(60.0);
                record_geom = Some((stage.center(), base_radius));
                if state.vibe.is_potato() {
                    panel::show(ui, state, stage, &c, now);
                } else {
                    let focus = pointer.filter(|pos| {
                        !is_still
                            && stage.contains(*pos)
                            && !state.vibe.typing
                            && !state.manager.dictation.open
                            && !state.yolo_confirm_open
                            && !egui::Popup::is_any_open(&ctx)
                    });
                    state.vibe.sky.lens.track(focus, ctx.input(|i| i.stable_dt));
                    show_record(ui, state, stage.center(), radius, true, &c, now);
                    let top = rect.with_max_y(stage.top() + 8.0);
                    fade_out(ui.painter(), top, c.bg, Color32::TRANSPARENT);
                    // Most of it goes behind the caption, and the rest so slowly that no edge shows.
                    let bottom = rect.with_min_y(stage.bottom() - 12.0);
                    let cover = |t: f32| c.bg.gamma_multiply(1.0 - (1.0 - t).powi(5));
                    for i in 0..10 {
                        let [from, to] = [i, i + 1].map(|i| (i as f32 / 10.0).powi(2));
                        let y = |t: f32| egui::lerp(bottom.y_range(), t);
                        fade_out(ui.painter(), bottom.with_min_y(y(from)).with_max_y(y(to)), cover(from), cover(to));
                    }
                    show_legend(ui, state, rect, &c);
                }
                let speaking = (!state.manager.dictation.open
                    && (state.dictation.is_recording() || state.dictation.is_transcribing()))
                    || state.vibe.speech.has_words();
                let show_asking_banner =
                    state.vibe.card.is_none() && !state.vibe.typing && !speaking && asking(state).is_some();
                let caption_bottom = if show_asking_banner {
                    (rect.bottom() - ui_row(48.0)).max(stage.bottom() + 28.0)
                } else {
                    rect.bottom()
                };
                let caption = Rect::from_min_max(
                    Pos2::new(rect.left(), stage.bottom() + 10.0),
                    Pos2::new(rect.right(), caption_bottom),
                );
                show_caption(ui, state, caption, &c, now, connected);
                if !state.vibe.is_potato() {
                    let vibe = &mut state.vibe;
                    let record = (stage.center(), radius, label_radius(radius, true));
                    vibe.speech.paint(ui.painter(), &vibe.sky, record, &c, p.dark, now);
                }
                if show_asking_banner {
                    let at = Pos2::new(rect.center().x, rect.bottom() - 28.0);
                    let room = (counter.left() - at.x - 10.0) * 2.0;
                    show_asking(ui, state, at, Align::Center, room.min(rect.width() - 48.0), &c);
                }
            }
            VibeLayout::Stream => {
                state.vibe.sky.lens = sky::Lens::default();
                let radius = if state.vibe.is_potato() { 32.0 } else { 74.0 };
                let dock = 2.0 * radius + 28.0;
                let caption_h = ui_row(64.0);
                let dock_top = (rect.bottom() - dock).max(stage.min.y + 40.0);
                let above_bottom = (dock_top - caption_h).max(stage.min.y + 40.0).min(dock_top);
                let above = Rect::from_min_max(stage.min, Pos2::new(rect.right(), above_bottom));
                show_stream(ui, state, above, &c);
                let center = Pos2::new(rect.center().x, rect.bottom() - radius - 14.0);
                record_geom = Some((center, radius));
                if state.vibe.is_potato() {
                    panel::mic(ui, state, center, &c);
                } else {
                    show_record(ui, state, center, radius, false, &c, now);
                }
                let caption = Rect::from_min_max(above.left_bottom(), Pos2::new(rect.right(), dock_top));
                show_caption(ui, state, caption, &c, now, connected);
                if !state.vibe.is_potato() {
                    let vibe = &mut state.vibe;
                    let record = (center, radius, label_radius(radius, false));
                    vibe.speech.paint(ui.painter(), &vibe.sky, record, &c, p.dark, now);
                }
                let mut at = center + Vec2::new(radius + 36.0, 0.0);
                at.y = at.y.min(counter.top() - 22.0);
                show_asking(ui, state, at, Align::Min, rect.right() - at.x - 16.0, &c);
            }
        }
        show_request(ui, state, rect, counter, &c, now);
        if state.vibe.typing {
            show_typing(ui, state, rect, counter, &c, now);
        }
        show_hud(ui, state, Rect::from_min_size(rect.min, Vec2::new(rect.width(), HUD_HEIGHT)), &c);
    });
    if let Some(geom) = record_geom {
        state.vibe.last_record = Some(geom);
    }
    if state.vibe.active {
        paint_fullscreen_transition(&ctx, &mut state.vibe, &c, now);
    }
    super::frame_stats::show_frame_counter(&ctx, state);
    if is_still && !on_hud && state.vibe.active && !pointer.is_some_and(|pos| counter.contains(pos)) {
        ctx.set_cursor_icon(CursorIcon::None);
    }
    if state.vibe.active && state.vibe.is_transitioning() {
        motion::next_frame(&ctx);
        return;
    }
    if state.vibe.is_potato() {
        let ms = if state.dictation.is_active() {
            33
        } else if !is_still || (state.vibe.hud_alpha - hud).abs() > 0.01 || state.vibe.band.is_busy() {
            66
        } else {
            200
        };
        ctx.request_repaint_after(Duration::from_millis(ms));
        return;
    }
    let is_lit = state.vibe.sky.surging() || state.vibe.speech.moves();
    let moving = !is_still || is_lit || (hud - state.vibe.hud_alpha).abs() > 0.01;
    if goes_on(state, moving) {
        motion::next_frame(&ctx);
    } else {
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

/// Whether the next frame looks different. Input and news from the daemon come through at once.
fn goes_on(state: &AppState, controls_move: bool) -> bool {
    let vibe = &state.vibe;
    let is_live = controls_move || state.dictation.is_active() || vibe.sent_echo.is_some();
    is_live || motion::is_on() && !vibe.is_resting
}

// ---------------------------------------------------------------------------
// The record
// ---------------------------------------------------------------------------

/// The time on the record, in whole seconds without motion.
fn clock(vibe: &VibeState) -> f64 {
    let now = vibe.band.now();
    if motion::is_on() { now } else { now.floor() }
}

/// Turns the mark on the label. Once nobody works and the last note is gone, it stops at the top.
fn turn(vibe: &mut VibeState) {
    let now = vibe.band.now();
    let is_playing = |seat: &Seat| seat.is_busy() || seat.notes.iter().any(|note| now - note.at < TURN);
    let turned = (now / TURN * 8.0).fract() as f32;
    let is_over = !vibe.band.seats().iter().any(is_playing);
    vibe.is_resting = is_over && (vibe.is_resting || turned < vibe.turned);
    vibe.turned = if vibe.is_resting || !motion::is_on() { 0.0 } else { turned };
}

#[derive(Clone)]
struct Groove {
    id: String,
    title: String,
    color: Color32,
    status: AgentStatus,
    notes: VecDeque<Note>,
}

impl Groove {
    fn font(&self, size: f32, selected: bool) -> egui::FontId {
        use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
        let face = fnv_bytes(FNV_OFFSET, self.id.as_bytes()) % 4;
        match (face, selected) {
            (0, _) => crate::theme::ui_mono(size - 0.5),
            (1, true) => ui_font(Weight::Bold, size),
            (_, true) | (2, false) => ui_font(Weight::SemiBold, size),
            (1, false) => ui_font(Weight::Regular, size + 0.5),
            _ => ui_font(Weight::Medium, size),
        }
    }
}

/// Keep the seating order across status changes and bank switches.
fn grooves(state: &AppState) -> Vec<Groove> {
    let seats = state.vibe.band.seats();
    let mut all: Vec<Groove> =
        seats.into_iter().filter_map(|seat| groove(state, seat.id, Some(seat.status), seat.notes)).collect();
    // Show the chosen idle agent when it fits on the first bank; avoid stranding a full bank of
    // busy agents behind a sparse or single-groove idle tail bank.
    if all.len() < BANK_SIZE
        && let Some(id) = &state.selected_agent_id
        && !all.iter().any(|groove| groove.id == *id)
        && let Some(groove) = groove(state, id.clone(), None, VecDeque::new())
    {
        all.push(groove);
    }
    all
}

fn bank_picker(ui: &mut Ui, state: &AppState, all: &[Groove], start: usize, at: Pos2) -> Option<String> {
    bank_picker_with_backdrop(ui, state, all, start, at, false)
}

fn bank_picker_with_backdrop(
    ui: &mut Ui,
    state: &AppState,
    all: &[Groove],
    start: usize,
    at: Pos2,
    backdrop: bool,
) -> Option<String> {
    let mut choose = None;
    let end = (start + BANK_SIZE).min(all.len());
    let range = format!("{:02}–{end:02} / {}", start + 1, all.len());
    let galley = ui.painter().layout_no_wrap(range, crate::theme::ui_mono(11.5), ON_VINYL);
    let btn_h = ui_row(25.0);
    let half = (galley.size().x * 0.5 + ui_row(16.0)).max(ui_row(51.0));
    if backdrop {
        let pill = Rect::from_center_size(at, Vec2::new(half * 2.0 + ui_row(28.0), btn_h));
        ui.painter().rect(
            pill,
            CornerRadius::same(6),
            Color32::from_black_alpha(200),
            Stroke::new(1.0, ON_VINYL.gamma_multiply(0.16)),
            StrokeKind::Inside,
        );
    }
    ui.painter().galley(at - galley.size() * 0.5, galley, ON_VINYL);
    let focus_p = vinyl_palette(&state.palette);
    for (by, icon, tip, key) in [
        (-1, Icon::ChevronLeft, "Previous bank", "Page Up"),
        (1, Icon::ChevronRight, "Next bank", "Page Down"),
    ] {
        let center = at + Vec2::new(by as f32 * half, 0.0);
        let id = Id::unique(("vibe_bank", by));
        let hit = Rect::from_center_size(center, Vec2::splat(btn_h));
        let resp = ui.interact(hit, id, Sense::click());
        let hot = resp.hovered() || resp.has_focus();
        if hot {
            ui.painter().rect_filled(hit.shrink(2.0), CornerRadius::same(5), ON_VINYL.gamma_multiply(0.14));
        }
        let color = if hot { Color32::WHITE } else { ON_VINYL.gamma_multiply(0.8) };
        crate::ui::widgets::paint_focus_ring(ui, &focus_p, hit, &resp);
        paint_icon(ui, icon, center, 17.0, color);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        if tooltip(resp.on_hover_cursor(CursorIcon::PointingHand), &state.palette, tip, Some(key)).clicked() {
            choose = Some(adjacent_bank(all, start, by).id.clone());
        }
    }
    choose
}

fn groove(state: &AppState, id: String, status: Option<AgentStatus>, notes: VecDeque<Note>) -> Option<Groove> {
    let agent = state.agents.get(&id)?;
    Some(Groove {
        title: agent.snapshot.display_title().to_owned(),
        color: identity_color(&agent.project_label).lerp_to_gamma(Color32::WHITE, 0.35),
        status: status.unwrap_or_else(|| agent.snapshot.agent_status()),
        notes,
        id,
    })
}

/// Clockwise from the needle at the top.
fn around(center: Pos2, radius: f32, angle: f32) -> Pos2 {
    center + Vec2::new(angle.sin(), -angle.cos()) * radius
}

fn arc(center: Pos2, radius: f32, from: f32, to: f32, lens: sky::Lens) -> Vec<Pos2> {
    let steps = ((to - from).abs() * radius / 7.0).ceil().clamp(2.0, 160.0) as usize;
    (0..=steps).map(|i| lens.pull(around(center, radius, from + (to - from) * i as f32 / steps as f32))).collect()
}

/// How visible a note is after `turned`, the part of a turn it has made. It is gone before it gets
/// to the names left of the needle.
fn fade(turned: f32) -> f32 {
    (1.0 - 0.5 * turned) * ((0.84 - turned) / 0.14).clamp(0.0, 1.0)
}

/// How large the label is on a record.
fn label_radius(radius: f32, is_large: bool) -> f32 {
    if is_large { (radius * 0.2).clamp(40.0, 84.0) } else { 25.0 }
}

/// Shows the record and lets the user choose an agent on it, or talk with a click in the middle.
fn show_record(ui: &mut Ui, state: &mut AppState, center: Pos2, radius: f32, is_large: bool, c: &Colors, now: f64) {
    let all = grooves(state);
    let start = bank_start(&all, state.selected_agent_id.as_deref());
    let grooves = &all[start..(start + BANK_SIZE).min(all.len())];
    let p = state.palette;
    let vinyl_p = vinyl_palette(&p);
    let clock = clock(&state.vibe);
    let level = if motion::is_on() { state.vibe.band.level() } else { 0.0 };
    let label = label_radius(radius, is_large);
    let painter = ui.painter().clone();

    let (heat, ring) = (state.vibe.speech.heat, state.vibe.speech.ring(now, label, radius));
    let record = sky::Record {
        center,
        radius,
        label,
        large: is_large,
        edge: c.label,
        text: c.text,
        mood: c.mood,
        dark: p.dark,
        heat,
        ring,
    };
    state.vibe.sky.paint(&painter, record, &all, clock, level);
    let lens = state.vibe.sky.lens;

    let mut outer = radius - if is_large { 22.0 } else { 8.0 };
    let inner = label + if is_large { 26.0 } else { 8.0 };
    let gap = ((outer - inner) / grooves.len().max(1) as f32).min(if is_large { GROOVE_GAP.0 } else { 9.0 });
    if is_large {
        // Names get longer away from the rim.
        let room = outer - inner - gap * grooves.len().saturating_sub(1) as f32;
        outer -= room.clamp(0.0, 30.0);
    }
    // Without room for every name, the inner grooves have none.
    let has_names = is_large && gap >= GROOVE_GAP.1 * 0.8;
    let scale = if is_large { (gap / 26.0).clamp(0.65, 1.15) } else { 0.42 };
    let mut chosen = None;
    let mut cue = None;
    for (i, groove) in grooves.iter().enumerate() {
        let at = outer - gap * i as f32;
        let is_selected = state.selected_agent_id.as_ref() == Some(&groove.id);
        let is_busy = matches!(groove.status, AgentStatus::Running | AgentStatus::NeedsInput);
        let row = Rect::from_min_max(
            Pos2::new(center.x - ((radius * radius - at * at).max(0.0).sqrt() - 14.0).max(60.0), center.y - at - gap * 0.5),
            Pos2::new(center.x + 14.0, center.y - at + gap * 0.5),
        );
        let (is_hovered, is_focused) = if is_large {
            let resp = ui.interact(row, Id::unique(("vibe_groove", &groove.id)), Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_selected, &groove.title)
            });
            let focused = resp.has_focus();
            let highlighted = resp.hovered() || focused;
            let resp = tooltip(resp.on_hover_cursor(CursorIcon::PointingHand), &p, &groove.title, None);
            if resp.clicked() {
                chosen = Some(groove.id.clone());
            }
            (highlighted, focused)
        } else {
            (false, false)
        };
        // The ring of a message brightens each groove it passes, and stays with the agent it is for.
        let passing = ring.map_or(0.0, |(r, power)| (1.0 - (r - at).abs() / 26.0).max(0.0) * power);
        let lit = if is_selected { state.vibe.speech.lit(now, at, label, radius) } else { 0.0 };
        let strength = match (is_selected || is_hovered, is_busy) {
            (true, _) => 0.55,
            (_, true) => 0.32,
            _ => 0.14,
        };
        let strength = f32::min(strength + 0.45 * passing.max(lit), 1.0);
        if is_selected {
            cue = Some((lens.pull(around(center, at, 0.0)), groove.color));
            let points = arc(center, at, 0.0, 0.62 * TAU, lens);
            let glow_width = if is_large { 8.0 } else { 5.0 };
            painter.add(Shape::line(points, Stroke::new(glow_width, groove.color.gamma_multiply(0.16))));
        }
        // Fade the groove line before the labels.
        for (from, to, part) in [(0.0, 0.62, 1.0), (0.62, 0.70, 0.7), (0.70, 0.77, 0.4), (0.77, 0.83, 0.15)] {
            let color = groove.color.gamma_multiply(strength * part);
            let points = arc(center, at, from * TAU, to * TAU, lens);
            if lit > 0.0 {
                let glow = groove.color.gamma_multiply(0.42 * lit * part);
                painter.add(Shape::line(points.clone(), Stroke::new(if is_large { 13.0 } else { 7.0 }, glow)));
            }
            painter.add(Shape::line(points, Stroke::new(if is_selected { 1.6 + 1.4 * lit } else { 1.0 }, color)));
        }
        for note in groove.notes.iter().rev() {
            let age = clock - note.at;
            if age >= TURN {
                break;
            }
            if age >= 0.0 {
                paint_note(&painter, center, at, note, age, scale, groove.color, &vinyl_p, lens);
            }
        }
        if has_names {
            let color = match groove.status {
                AgentStatus::NeedsInput => vinyl_p.dot_warning.lerp_to_gamma(Color32::WHITE, 0.25),
                AgentStatus::Failed => vinyl_p.dot_danger.lerp_to_gamma(Color32::WHITE, 0.3),
                _ if is_selected || is_hovered => ON_VINYL,
                _ => ON_VINYL.gamma_multiply(if is_busy { 0.72 } else { 0.48 }),
            };
            let dot = Pos2::new(center.x - 15.0, center.y - at);
            paint_status_indicator(&painter, dot, groove.status, &vinyl_p, state.anim_time());
            let font = groove.font(12.5, is_selected);
            let name = truncated_galley(&painter, &groove.title, font, color, (dot.x - 28.0 - row.left()).max(20.0));
            let text_at = Pos2::new(dot.x - 18.0 - name.size().x, dot.y - name.size().y * 0.5);
            if is_selected || is_hovered {
                let pill = Rect::from_min_max(
                    text_at - Vec2::new(8.0, 2.0),
                    Pos2::new(dot.x - 10.0, dot.y + name.size().y * 0.5 + 2.0),
                );
                painter.rect_filled(pill, 5.0, groove.color.gamma_multiply(if is_selected { 0.24 } else { 0.13 }));
                if is_focused {
                    painter.rect_stroke(pill, 5.0, Stroke::new(1.0, vinyl_p.border_focus), StrokeKind::Inside);
                }
            }
            painter.galley(text_at, name, color);
        }
    }

    // The needle.
    let top = Pos2::new(center.x, center.y - radius - if is_large { 12.0 } else { 6.0 });
    let end = Pos2::new(center.x, center.y - label - if is_large { 12.0 } else { 5.0 });
    painter.line_segment([top, end], Stroke::new(1.4, c.label.gamma_multiply(0.55 + 0.45 * level)));
    painter.circle_filled(top, if is_large { 3.5 } else { 2.0 }, c.label);

    if let Some((at, tint)) = cue {
        let size = if is_large { 4.5 } else { 3.0 };
        painter.circle_filled(at, size + 3.0, tint.gamma_multiply(0.25));
        painter.circle(at, size, c.bg, Stroke::new(1.5, tint));
    }

    show_label(ui, state, center, label, is_large, c);
    if is_large && all.len() > BANK_SIZE {
        let at = center + Vec2::new(0.0, label + 4.0 + ui_row(25.0) * 0.5);
        chosen = bank_picker_with_backdrop(ui, state, &all, start, at, true).or(chosen);
        // Lower-rim ticks track every agent across all banks.
        let shown = all.len().min(100);
        let step = (PI * 0.76 / shown as f32).min(0.045);
        for (i, g) in all.iter().take(shown).enumerate() {
            let angle = PI + ((shown - 1) as f32 * 0.5 - i as f32) * step;
            let active = (start..start + BANK_SIZE).contains(&i);
            let note = g.notes.iter().rev().find(|n| n.at <= clock);
            let hit = if motion::is_on() {
                note.map_or(0.0, |n| (1.0 - (clock - n.at) as f32 / 0.65).max(0.0))
            } else {
                0.0
            };
            let tint = if g.status == AgentStatus::NeedsInput { vinyl_p.dot_warning } else { g.color };
            let ink = tint.gamma_multiply((if active { 0.65 } else { 0.28 }) + hit * 0.35);
            let base = radius - 6.0;
            painter.line_segment(
                [around(center, base, angle), around(center, base - 3.0 - hit * 7.0, angle)],
                Stroke::new((step * radius * 0.42).clamp(1.0, 3.0), ink),
            );
        }
    }
    if let Some(id) = chosen {
        state.vibe.pointer_moved = now;
        state.select_agent(id);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_note(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    note: &Note,
    age: f64,
    scale: f32,
    color: Color32,
    p: &Palette,
    lens: sky::Lens,
) {
    let turned = (age / TURN) as f32;
    let seen = fade(turned);
    if seen <= 0.0 {
        return;
    }
    let angle = turned * TAU;
    let at = lens.pull(around(center, radius, angle));
    let color = match note.touch {
        Touch::Ask => p.dot_warning,
        Touch::Fail => p.dot_danger,
        Touch::Done => p.dot_success,
        _ => color,
    };
    // A note lights up as it passes the needle.
    let fresh = if motion::is_on() { (1.0 - age / 0.7).max(0.0) as f32 } else { 0.0 };
    if fresh > 0.0 {
        let size = scale * (8.0 + 20.0 * (1.0 - fresh)) * (0.7 + 0.5 * note.weight);
        painter.circle_filled(at, size, color.gamma_multiply(fresh * fresh * 0.45));
    }
    let ink = color.lerp_to_gamma(Color32::WHITE, fresh * 0.7).gamma_multiply(seen);
    let out = Vec2::new(angle.sin(), -angle.cos());
    match note.touch {
        Touch::Look => {
            painter.circle_stroke(at, 2.8 * scale, Stroke::new(1.3 * scale.max(0.7), ink));
        }
        Touch::Edit => {
            painter.circle_filled(at, scale * (2.6 + 4.6 * note.weight), ink);
        }
        Touch::Run => {
            let half = out * 6.0 * scale;
            painter.line_segment([at - half, at + half], Stroke::new(2.4 * scale.max(0.6), ink));
        }
        Touch::Write | Touch::Think => {
            let long = (0.42 / TURN) as f32 * TAU;
            let width = if note.touch == Touch::Write { 2.6 } else { 1.2 };
            painter.add(Shape::line(arc(center, radius, angle, angle + long, lens), Stroke::new(width * scale.max(0.6), ink)));
        }
        Touch::Start => {
            painter.circle_filled(at, 1.8 * scale, ink);
        }
        Touch::Ask => {
            let size = 4.6 * scale;
            let side = Vec2::new(out.y, -out.x);
            let points = vec![at + out * size, at + side * size, at - out * size, at - side * size];
            painter.add(Shape::closed_line(points, Stroke::new(1.6 * scale.max(0.7), ink)));
        }
        Touch::Done => {
            painter.circle_filled(at, scale * 3.0, ink);
            painter.circle_stroke(at, scale * 6.0, Stroke::new(1.0, ink.gamma_multiply(0.6)));
        }
        Touch::Fail => {
            for turn in [PI / 4.0, -PI / 4.0] {
                let half = Vec2::angled(turn) * 5.0 * scale;
                painter.line_segment([at - half, at + half], Stroke::new(1.8 * scale.max(0.7), ink));
            }
        }
    }
}

/// Center record label and mic button.
fn show_label(ui: &mut Ui, state: &mut AppState, center: Pos2, radius: f32, is_large: bool, c: &Colors) {
    let hit = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    let resp = ui.interact(hit, Id::unique("vibe_label"), Sense::click());
    let phase = state.dictation.phase.clone();
    let hands_free = state.dictation.listen_mode == ListenMode::HandsFree;
    let energy = state.dictation.energy;
    let heat = state.vibe.speech.heat;
    let is_recording = phase == DictationPhase::Recording;
    let is_open = is_recording || phase == DictationPhase::Listening;
    let painter = ui.painter();

    if is_open {
        let bands = &state.dictation.bands;
        for (i, band) in bands.iter().chain(bands.iter().rev()).enumerate() {
            let angle = (i as f32 + 0.5) / (2 * bands.len()) as f32 * TAU;
            let long = (1.5 + band * if is_recording { 20.0 } else { 8.0 }) * (radius / 70.0).max(0.5);
            let ends = [around(center, radius + 3.0, angle), around(center, radius + 3.0 + long, angle)];
            painter.line_segment(ends, Stroke::new(2.0, c.label.gamma_multiply(0.5 + 0.5 * band)));
        }
    }
    let fill = match &phase {
        DictationPhase::Error(_) => state.palette.dot_warning,
        _ if is_recording => c.label.lerp_to_gamma(Color32::WHITE, 0.15 + 0.35 * energy),
        _ if resp.hovered() => c.label.lerp_to_gamma(Color32::WHITE, 0.18),
        _ => c.label,
    };
    let fill = fill.lerp_to_gamma(Color32::WHITE, 0.8 * heat);
    let radius = radius * (1.0 + 0.09 * heat);
    let keycap = state.vibe.is_potato() && state.vibe.panel.is_some() && !is_recording;
    let pressed = resp.is_pointer_button_down_on();
    let depth = if motion::is_on() {
        ui.ctx().animate_bool_with_time(resp.id.with("press"), pressed, 0.10)
    } else {
        f32::from(pressed)
    };
    let label_ink = if matches!(phase, DictationPhase::Error(_)) {
        state.palette.on_accent(fill)
    } else {
        c.on_label
    };
    if !keycap {
        painter.circle_filled(center, radius + 2.0, c.on_label);
        painter.circle_stroke(center, radius + 2.0, Stroke::new(1.0, fill.gamma_multiply(0.55)));
    }
    if resp.has_focus() {
        let ring_color = if state.palette.high_contrast || state.palette.eink {
            ON_VINYL
        } else {
            c.label
        };
        painter.circle_stroke(center, radius + 5.0, Stroke::new(1.5, ring_color));
    }
    let center = center + Vec2::new(0.0, 1.5 * depth);
    let radius = radius - 2.0 * depth;
    painter.circle_filled(center, radius, if keycap { fill.gamma_multiply(0.42) } else { fill });
    if !keycap {
        painter.circle_stroke(center, radius - 1.0, Stroke::new(1.0, Color32::WHITE.gamma_multiply(0.38)));
    }
    painter.circle_stroke(center, radius - 5.0, Stroke::new(1.0, label_ink.gamma_multiply(0.18)));
    if motion::is_on() && !state.vibe.is_potato() {
        let turned = state.vibe.turned * TAU;
        painter.circle_filled(around(center, radius - 5.0, turned), if is_large { 2.4 } else { 1.4 }, label_ink.gamma_multiply(0.7));
    }

    let icon = match &phase {
        DictationPhase::Error(_) => Icon::CircleAlert,
        DictationPhase::Transcribing => Icon::Ellipsis,
        _ => Icon::MicVocal,
    };
    let lift = if is_large { 8.0 } else { 0.0 };
    paint_icon(ui, icon, center - Vec2::new(0.0, lift), if is_large { 22.0 } else { 16.0 }, label_ink);
    let (word, tip) = match &phase {
        DictationPhase::Recording if state.vibe.ends.is_some() => ("Wait", "Turning speech into text"),
        DictationPhase::Recording if state.vibe.held.is_some() => ("Release", "Let go of Space to send what you said"),
        DictationPhase::Recording => ("Enter", "Send what you said"),
        DictationPhase::Transcribing => ("Wait", "Turning speech into text"),
        DictationPhase::Listening => ("On", "The microphone is open and sends when you pause. Click to close it."),
        DictationPhase::Error(_) => ("Retry", "Try the microphone again"),
        DictationPhase::Muted if hands_free => ("Off", "Open the microphone"),
        DictationPhase::Muted => ("Space", "Talk to the chosen agent. Hold Space and let go to send, or tap it and press Enter."),
    };
    if is_large {
        let font = ui_font(Weight::SemiBold, (radius * 0.22).min(11.5));
        ui.painter().text(center + Vec2::new(0.0, 14.0), Align2::CENTER_CENTER, word, font, label_ink);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));
    let shortcut = match phase {
        DictationPhase::Recording if state.vibe.held.is_none() => Some("Enter"),
        DictationPhase::Recording => None,
        DictationPhase::Transcribing => None,
        _ => Some("Space"),
    };
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if tooltip(resp, &state.palette, tip, shortcut).clicked() {
        let ctx = ui.ctx().clone();
        talk(&ctx, state);
    }
}

/// What the marks mean, while the controls show.
fn show_legend(ui: &Ui, state: &AppState, rect: Rect, c: &Colors) {
    const MARKS: [(Touch, &str); 7] = [
        (Touch::Look, "reads"),
        (Touch::Edit, "edits"),
        (Touch::Run, "runs a command"),
        (Touch::Write, "writes"),
        (Touch::Ask, "asks you"),
        (Touch::Done, "is done"),
        (Touch::Fail, "failed"),
    ];
    let alpha = ((state.vibe.hud_alpha - HUD_FADED) / (1.0 - HUD_FADED)).clamp(0.0, 1.0);
    if alpha < 0.02 || rect.width() < 1000.0 {
        return;
    }
    let mut painter = ui.painter().clone();
    painter.multiply_opacity(alpha);
    let legend_p = backdrop_palette(&state.palette, c.bg);
    let step = ui_row(22.0);
    let mut y = rect.bottom() - 26.0 - step * (MARKS.len() - 1) as f32;
    for (touch, text) in MARKS {
        let at = Pos2::new(rect.left() + 32.0, y);
        // Drawn a little after the needle, where a mark has its own look and stands upright.
        let note = Note { at: 0.0, touch, weight: 0.4, hz: 0.0, pan: 0.0 };
        let age = 1.0;
        let turned = (age / TURN) as f32 * TAU;
        let center = at - Vec2::new(turned.sin(), -turned.cos()) * 60.0;
        paint_note(&painter, center, 60.0, &note, age, 1.0, c.text, &legend_p, sky::Lens::default());
        painter.text(at + Vec2::new(16.0, 0.0), Align2::LEFT_CENTER, text, ui_font(Weight::Regular, 12.5), c.muted);
        y += step;
    }
}

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// What the user says, what the chosen agent said last, or what this is.
fn show_caption(ui: &mut Ui, state: &mut AppState, rect: Rect, c: &Colors, now: f64, connected: bool) {
    let is_record = state.vibe.layout == VibeLayout::Record;
    if (!state.manager.dictation.open
        && (state.dictation.is_recording() || state.dictation.is_transcribing()))
        || state.vibe.speech.has_words()
    {
        show_speech(ui, state, rect, c, now);
        return;
    }
    if state.vibe.speech.is_flying() {
        return;
    }
    let width = (rect.width() - 80.0).min(720.0).max((rect.width() - 24.0).min(240.0).max(1.0));
    let area = Rect::from_center_size(rect.center(), Vec2::new(width, rect.height()));
    let layout = Layout::top_down(Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout));
    ui.set_clip_rect(area.expand(8.0).intersect(ui.clip_rect()));
    let mut line = |text: &str, weight: Weight, size: f32, color: Color32| {
        let text = RichText::new(text).font(ui_font(weight, size)).color(color);
        ui.add(egui::Label::new(text).wrap().selectable(false));
    };

    if let Some(echo) = &state.vibe.sent_echo {
        let left = 1.0 - ((now - echo.started) / ECHO_STAYS) as f32;
        line(&head(&echo.text, 170), Weight::Medium, 16.0, c.text.gamma_multiply((left * 3.0).clamp(0.0, 1.0)));
        return;
    }
    if let DictationPhase::Error(error) = &state.dictation.phase {
        line(error, Weight::Regular, 13.5, state.palette.status_text(state.palette.status_warning, c.bg));
        return;
    }
    if !connected {
        line("Waiting for the daemon", Weight::Regular, 14.0, c.muted);
        return;
    }
    if state.vibe.player.as_ref().is_some_and(Player::has_failed) {
        line(NO_PLAYER, Weight::Regular, 13.0, c.muted);
        // The intro describes what is heard.
        if is_record && now - state.vibe.entered < INTRO {
            return;
        }
    }
    if is_record && state.vibe.is_potato() && now - state.vibe.entered < INTRO {
        line("Each column follows an agent. Flip its numbered switch to select it.", Weight::Medium, 15.0, c.text);
        let hint = if motion::is_calm() {
            "Hold Space to talk"
        } else {
            "Hold Space to talk · P to switch back to the record"
        };
        line(hint, Weight::Regular, 13.0, c.muted);
        return;
    }
    if is_record && now - state.vibe.entered < INTRO {
        line("Your agents are playing. Each one has a groove, and what it does is a note.", Weight::Medium, 16.0, c.text);
        let more = if !state.vibe.band.is_busy() {
            "Nobody works right now, so it is silent."
        } else {
            "A phrase that keeps coming back is a question for you. Silence means they are done."
        };
        line(more, Weight::Regular, 13.5, c.muted);
        return;
    }
    let agent = state.selected_agent_id.as_deref().and_then(|id| Some((id, state.agents.get(id)?)));
    let Some((id, agent)) = agent else {
        let hint = if !is_record {
            "Use [ or ] to choose an agent."
        } else if state.vibe.is_potato() {
            "Choose an agent on the panel."
        } else {
            "Click a groove to choose an agent."
        };
        line(hint, Weight::Regular, 14.0, c.muted);
        return;
    };
    let id = id.to_owned();
    let title = agent.snapshot.display_title().to_owned();
    let doing = (agent.snapshot.is_running() || agent.snapshot.has_pending_permissions()).then(|| activity(state, &id));
    if !is_record {
        if let Some(doing) = doing {
            line(&doing, Weight::Regular, 13.0, c.muted);
        }
        return;
    }
    if state.vibe.card.is_some() {
        // The card has this place and names the agent.
        return;
    }
    let above = doing.as_ref().map_or(title, |doing| format!("{title}: {doing}"));
    line(&head(&above, 110), Weight::Regular, 13.0, c.muted);
    if let Some(words) = cached_last_words(state, &id, doing.is_some()) {
        line(&words, Weight::Regular, 16.5, c.text);
        if !state.vibe.is_potato() && motion::is_on() {
            state.vibe.sky.caption(words);
        }
    }
}

/// What the user says, in large words above the keys that end it.
fn show_speech(ui: &Ui, state: &mut AppState, rect: Rect, c: &Colors, now: f64) {
    let is_record = state.vibe.layout == VibeLayout::Record;
    let (size, rows) = if is_record { ((rect.width() / 34.0).clamp(20.0, 30.0), 3) } else { (22.0, 2) };
    let is_recording = state.dictation.is_recording() && !state.vibe.speech.has_left();
    let painter = ui.painter();
    if !is_record {
        // The conversation fades out behind the words.
        let top = rect.top() - 20.0;
        fade_out(painter, rect.with_min_y(top - 36.0).with_max_y(top), Color32::TRANSPARENT, c.bg);
        painter.rect_filled(rect.with_min_y(top).with_max_y(rect.top()), 0.0, c.bg);
    }
    let keys = Pos2::new(rect.center().x, rect.bottom() - if is_record { 20.0 } else { 10.0 });
    let hint = match (is_recording, state.vibe.held.is_some()) {
        (true, true) => "Let go of Space to send, Esc cancels",
        (true, false) => "Enter sends, Esc cancels",
        _ if state.dictation.is_active() => "Esc cancels",
        _ => "",
    };
    let warning = state.dictation.recording_limit_warning().map(|seconds| {
        format!("{seconds}s left before the 30-minute recording limit")
    });
    let hint_color = if warning.is_some() {
        state.palette.status_text(state.palette.status_warning, c.bg)
    } else {
        c.muted
    };
    painter.text(keys, Align2::CENTER_CENTER, warning.as_deref().unwrap_or(hint), ui_font(Weight::Regular, 12.5), hint_color);
    let width = (rect.width() - 80.0).min(34.0 * size).max((rect.width() - 24.0).min(240.0).max(1.0));
    let high = size * 1.26 * rows as f32;
    let area = Rect::from_center_size(Pos2::new(rect.center().x, keys.y - 12.0 - high * 0.5), Vec2::new(width, high));
    if state.vibe.speech.has_words() {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let clip = if is_record { rect } else { rect.with_min_y(rect.top() - 20.0) };
        let clipped = painter.with_clip_rect(clip.intersect(painter.clip_rect()));
        state.vibe.speech.show(&clipped, area, size, rows, c, dt, now);
    } else if !state.vibe.speech.has_left() {
        let text = if is_recording { "Listening" } else { "Turning speech into text" };
        painter.text(area.center(), Align2::CENTER_CENTER, text, ui_font(Weight::Medium, size), c.muted);
    }
}

/// Max raw bytes inspected from a single paragraph before stripping markdown to 210 characters.
const MAX_CAPTION_SCAN: usize = 2048;

fn bounded_slice(text: &str, from_end: bool) -> &str {
    if text.len() <= MAX_CAPTION_SCAN {
        return text;
    }
    if from_end {
        let mut start = text.len() - MAX_CAPTION_SCAN;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let slice = &text[start..];
        slice.find(char::is_whitespace).map_or(slice, |ws| &slice[ws + 1..])
    } else {
        let mut end = MAX_CAPTION_SCAN;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        &text[..end]
    }
}

/// Tail of streaming reply or start of finished conclusion, cached across frames.
fn cached_last_words(state: &mut AppState, agent_id: &str, is_running: bool) -> Option<String> {
    let (row_id, raw_window) = {
        let rows = &state.timelines.get(agent_id)?.rows;
        let (row_id, text) = rows.iter().rev().find_map(|row| match &row.kind {
            TimelineRowKind::Assistant { md, .. } if !md.source.trim().is_empty() => Some((row.id, md.source.trim())),
            _ => None,
        })?;
        let part = if is_running {
            text.rsplit("\n\n").map(str::trim).find(|part| !part.is_empty() && !part.starts_with("```"))?
        } else {
            text.split("\n\n").map(str::trim).find(|part| !part.is_empty() && !part.starts_with("```"))?
        };
        (row_id, bounded_slice(part, is_running))
    };
    if let Some(cache) = &mut state.vibe.last_words
        && cache.agent_id == agent_id
        && cache.is_running == is_running
        && cache.row_id == row_id
        && cache.raw_window == raw_window
    {
        #[cfg(test)]
        {
            cache.hits += 1;
        }
        return Some(cache.value.clone());
    }
    let raw_window = raw_window.to_owned();
    let words = plain(&raw_window);
    let value = if is_running { tail(&words, 210).to_owned() } else { head(&words, 210) };
    state.vibe.last_words = Some(LastWordsCache {
        agent_id: agent_id.to_owned(),
        is_running,
        row_id,
        raw_window,
        value: value.clone(),
        #[cfg(test)]
        hits: 0,
    });
    Some(value)
}

/// Markdown without its marks, on one line.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['*', '`', '[', '#', '\n']) {
        out.push_str(&rest[..at]);
        let mark = rest.as_bytes()[at];
        rest = &rest[at + 1..];
        match mark {
            b'\n' => out.push(' '),
            // A link keeps its text only.
            b'[' => match rest.split_once("](").and_then(|(name, after)| Some((name, after.split_once(')')?.1))) {
                Some((name, after)) if !name.contains(['[', '\n']) => {
                    out.push_str(name.trim_matches(['`', '*']));
                    rest = after;
                }
                _ => out.push('['),
            },
            // Only a heading has its mark at the start of a line.
            b'#' if !(out.is_empty() || out.ends_with([' ', '#'])) => out.push('#'),
            _ => {}
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn activity(state: &AppState, agent_id: &str) -> String {
    if state.agents.get(agent_id).is_some_and(|agent| agent.snapshot.agent_status() == AgentStatus::NeedsInput) {
        return "waits for your answer".to_owned();
    }
    let rows = state.timelines.get(agent_id).map_or(&[][..], |tl| tl.rows.as_slice());
    for row in rows.iter().rev().take(6) {
        match &row.kind {
            TimelineRowKind::ToolCall { name, status, summary, detail, .. } if status == "running" => {
                let label = tool_label(name, detail.as_deref());
                let summary = summary.lines().next().unwrap_or_default().trim();
                return if summary.is_empty() { label } else { format!("{label} {}", head(summary, 70)) };
            }
            TimelineRowKind::Reasoning { .. } => return "thinking".to_owned(),
            TimelineRowKind::Assistant { .. } => return "writing".to_owned(),
            _ => {}
        }
    }
    "working".to_owned()
}

/// The last `max` characters, from the start of a word.
fn tail(text: &str, max: usize) -> &str {
    let Some((start, _)) = text.char_indices().rev().nth(max) else {
        return text;
    };
    let cut = &text[start..];
    cut.find(' ').map_or(cut, |space| &cut[space + 1..])
}

fn show_stream(ui: &mut Ui, state: &mut AppState, rect: Rect, c: &Colors) {
    let extras = &state.config.timeline_tasks;
    let opts = TimelineOpts {
        content_width: state.config.content_width,
        user_bubble_percent: state.config.user_bubble_percent,
        content_font_size: state.config.content_font_size + 1.0,
        code_font_size: state.config.code_font_size,
        auto_expand_reasoning: false,
        display: state.config.chat_display,
        message_gap: state.config.density.message_gap() + 4.0,
        tool_gap: state.config.density.tool_gap(),
        agent_steps: extras.use_agent_steps(),
        tool_icons: extras.use_tool_icons(),
        open_failed_calls: extras.use_open_failed(),
        block_details_panel: false,
        rich_turn_footer: false,
        quote_actions: false,
    };
    let mut content = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    content.set_clip_rect(rect.intersect(ui.clip_rect()));
    let surface2 = state.palette.surface2;
    if !state.palette.dark && !state.palette.high_contrast && !state.palette.eink {
        // The gray behind inline code would vanish on the tint of the mood.
        state.palette.surface2 = c.bg.lerp_to_gamma(Color32::BLACK, 0.06);
    }
    timeline::show_timeline(&mut content, state, opts);
    state.palette.surface2 = surface2;
    let height = Vec2::new(rect.width(), 32.0);
    fade_out(ui.painter(), Rect::from_min_size(rect.min, height), c.bg, Color32::TRANSPARENT);
    fade_out(ui.painter(), Rect::from_min_size(rect.left_bottom() - Vec2::new(0.0, 32.0), height), Color32::TRANSPARENT, c.bg);
}

fn fade_out(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    for (at, color) in [
        (rect.left_top(), top),
        (rect.right_top(), top),
        (rect.left_bottom(), bottom),
        (rect.right_bottom(), bottom),
    ] {
        mesh.colored_vertex(at, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// The request of the chosen agent. The conversation has its own card for it.
fn show_request(ui: &mut Ui, state: &mut AppState, screen: Rect, counter: Rect, c: &Colors, now: f64) {
    let request = state
        .selected_agent_id
        .as_deref()
        .and_then(|id| state.agents.get(id)?.snapshot.pending_permissions.as_deref()?.first())
        .cloned();
    let Some(request) = request else {
        state.vibe.card = None;
        return;
    };
    if state.vibe.card.as_ref().is_none_or(|(id, _)| *id != request.id) {
        state.vibe.card = Some((request.id.clone(), now));
    }
    if state.vibe.layout == VibeLayout::Stream || state.vibe.typing {
        return;
    }
    let agent = state.selected_agent_id.as_deref().and_then(|id| state.agents.get(id));
    let agent = agent.map(|agent| agent.snapshot.display_title().to_owned()).unwrap_or_default();
    let width = (screen.width() - 48.0).min(540.0).max((screen.width() - 16.0).min(300.0).max(120.0));
    let inset = if screen.center().x + width * 0.5 > counter.left() - 8.0 {
        screen.bottom() - counter.top() + 8.0
    } else {
        20.0
    };
    let can_answer = request.auto_approve_answer().is_some();
    let (mut allow, mut deny, mut open) = (false, false, false);
    let p = state.palette.on_own_surface();
    let shadow = p.shadow(egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 110 } else { 42 }),
    });
    egui::Area::new(Id::unique("vibe_request"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -inset))
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(c.glass)
                .stroke(Stroke::new(1.0, p.dimmed(p.dot_warning, 0.6)))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(16, 12))
                .shadow(shadow)
                .show(ui, |ui| {
                    ui.set_width(width - 32.0);
                    let agent_text = RichText::new(head(&agent, 60)).font(ui_font(Weight::Regular, 12.5)).color(p.foreground_muted);
                    ui.add(egui::Label::new(agent_text).truncate().selectable(false));
                    let title = request.title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(&request.name);
                    let title_text = RichText::new(title).font(ui_font(Weight::SemiBold, 13.5)).color(p.foreground);
                    ui.add(egui::Label::new(title_text).wrap().selectable(false));
                    if let Some(more) = request.description.as_deref().filter(|text| !text.trim().is_empty()) {
                        let more = RichText::new(head(more, 180)).font(ui_font(Weight::Regular, 12.5)).color(p.foreground_muted);
                        ui.add(egui::Label::new(more).wrap());
                    }
                    ui.add_space(10.0);
                    dialog_buttons(ui, |ui| {
                        if can_answer {
                            let label = format!("{} (Y)", request.allow_label());
                            allow = TextButton::new(ButtonKind::Primary, &label).show(ui, &p).clicked();
                            deny = TextButton::new(ButtonKind::Secondary, "Deny (N)").show(ui, &p).clicked();
                        } else {
                            open = TextButton::new(ButtonKind::Primary, "Answer (Enter)").show(ui, &p).clicked();
                        }
                    });
                });
        });
    if allow || deny {
        answer_request(state, allow);
    } else if open {
        set_layout(state, VibeLayout::Stream);
    }
}

/// Says that another agent waits, and goes there on a click.
fn show_asking(ui: &mut Ui, state: &mut AppState, at: Pos2, align: Align, max_width: f32, c: &Colors) {
    let Some((id, title)) = asking(state).filter(|_| max_width > 140.0) else {
        return;
    };
    let p = state.palette.on_own_surface();
    let painter = ui.painter().clone();
    let font = ui_font(Weight::Medium, 13.0);
    let key_size = ui_row(20.0);
    let pad = 62.0 + key_size;
    let text = truncated_galley(
        &painter,
        &format!("Question from {title}"),
        font,
        p.foreground,
        (max_width.min(420.0) - pad).max(24.0),
    );
    let size = Vec2::new(text.size().x + pad, ui_row(34.0));
    let left = if align == Align::Center { at.x - size.x * 0.5 } else { at.x };
    let rect = Rect::from_min_size(Pos2::new(left, at.y - size.y * 0.5), size);
    let resp = ui.interact(rect, Id::unique("vibe_asking"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Question from {title}")));
    let hot = resp.hovered() || resp.has_focus();
    let line = if hot { p.dot_warning } else { p.dimmed(p.dot_warning, 0.6) };
    painter.rect(rect, CornerRadius::same(10), c.glass, Stroke::new(1.0, line), StrokeKind::Inside);
    paint_hover(ui, &p, resp.id, rect, CornerRadius::same(10), hot);
    paint_focus_ring(ui, &p, rect, &resp);
    let dot = Pos2::new(rect.left() + 20.0, at.y);
    paint_status_indicator(&painter, dot, AgentStatus::NeedsInput, &p, state.anim_time());
    painter.galley(Pos2::new(dot.x + 14.0, at.y - text.size().y * 0.5), text, p.foreground);
    let key = Rect::from_center_size(Pos2::new(rect.right() - key_size * 0.5 - 12.0, at.y), Vec2::splat(key_size));
    painter.rect_stroke(key, CornerRadius::same(5), Stroke::new(1.0, p.dimmed(p.foreground_muted, 0.5)), StrokeKind::Inside);
    painter.text(key.center(), Align2::CENTER_CENTER, "J", ui_font(Weight::SemiBold, 11.5), p.foreground_muted);
    let tip = format!("Jump to {title}");
    if tooltip(resp, &p, &tip, Some("J")).clicked() {
        state.select_agent(id);
    }
}

fn show_typing(ui: &mut Ui, state: &mut AppState, screen: Rect, counter: Rect, c: &Colors, now: f64) {
    let width = (screen.width() - 64.0).min(600.0).max((screen.width() - 16.0).min(260.0).max(120.0));
    let inset = if screen.center().x + width * 0.5 > counter.left() - 8.0 {
        (screen.bottom() - counter.top() + 8.0).max(36.0)
    } else {
        36.0
    };
    let mut submit = false;
    let p = state.palette.on_own_surface();
    let shadow = p.shadow(egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 110 } else { 42 }),
    });
    let border = if p.high_contrast || p.eink { p.border_focus } else { c.accent.gamma_multiply(0.7) };
    let placeholder = state
        .selected_agent_id
        .as_deref()
        .and_then(|id| state.agents.get(id))
        .map(|agent| format!("Message {}", head(agent.snapshot.display_title(), 48)))
        .unwrap_or_else(|| "Choose an agent first".to_owned());
    egui::Area::new(Id::unique("vibe_typing"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -inset))
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(c.glass)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(16, 12))
                .shadow(shadow)
                .show(ui, |ui| {
                    let field_id = Id::unique("vibe_typing_field");
                    let resp = show_message_line(
                        ui,
                        &p,
                        field_id,
                        &mut state.vibe.typed,
                        |ui, text| {
                            let hint = RichText::new(&placeholder).color(p.foreground_muted);
                            let field = egui::TextEdit::singleline(text)
                                .id(field_id)
                                .frame(egui::Frame::NONE)
                                .desired_width(width - 32.0)
                                .font(ui_font(Weight::Regular, 15.0))
                                .text_color(p.foreground)
                                .hint_text(hint);
                            field.show(ui)
                        },
                    );
                    ui.add_space(4.0);
                    let hint = RichText::new("Enter sends, Esc closes")
                        .font(ui_font(Weight::Regular, 11.5))
                        .color(p.foreground_muted);
                    ui.add(egui::Label::new(hint).selectable(false));
                    if std::mem::take(&mut state.vibe.focus_typing) {
                        resp.request_focus();
                    }
                    submit = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                });
        });
    if submit {
        let text = std::mem::take(&mut state.vibe.typed).trim().to_owned();
        state.vibe.typing = false;
        if !text.is_empty() {
            send(state, text, now);
        }
    }
}

/// Top controls fading on pointer idle.
fn show_hud(ui: &mut Ui, state: &mut AppState, rect: Rect, c: &Colors) {
    let ctx = ui.ctx().clone();
    let (p, y, id) = (state.palette, rect.center().y, Id::unique("vibe_hud"));
    let hud_p = Palette { foreground: c.text, foreground_muted: c.muted, ..p };
    let alpha = state.vibe.hud_alpha.clamp(HUD_FADED, 1.0);
    let toggle_w = panel::toggle_width(ui);
    let show_yolo_btn = state.config.builtin_plugin_uis.use_yolo() && !state.yolo_mode;
    let right_buttons = 7 + usize::from(show_yolo_btn);
    let style_right = rect.right() - 26.0 - 32.0 * right_buttons as f32 + 13.0;

    // Always in sight, since it approves everything meanwhile.
    let yolo_badge = if state.yolo_mode {
        let font = ui_font(Weight::SemiBold, 12.5);
        let warn_ink = p.status_text(p.status_warning, c.bg);
        let galley = ui.painter().layout_no_wrap("YOLO".to_owned(), font, warn_ink);
        let badge_w = (galley.size().x + 38.0).max(78.0);
        let min_left_end = rect.left() + 92.0 + toggle_w + 12.0;
        let max_badge_right = (style_right - 72.0 - 12.0).max(min_left_end + badge_w);
        let badge_x = rect
            .center()
            .x
            .min(max_badge_right - badge_w * 0.5)
            .max(min_left_end + badge_w * 0.5);
        let badge = Rect::from_center_size(Pos2::new(badge_x, y), Vec2::new(badge_w, ui_row(26.0)));
        let resp = ui.interact(badge, id.with("yolo_badge"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        let hot = resp.hovered() || resp.has_focus();
        // The same pulse as in the main window.
        let phase = if motion::is_on() && !state.vibe.is_resting { pulse_phase(ctx.input(|i| i.time)) } else { 0.5 };
        let boost = if hot { 0.16 } else { 0.0 };
        let line = Stroke::new(1.0, p.dot_warning.gamma_multiply((0.15 + 0.45 * phase + boost).min(1.0)));
        let fill = p.dot_warning.gamma_multiply((0.08 + 0.22 * phase + boost * 0.6).min(1.0));
        ui.painter().rect(badge, CornerRadius::same(6), fill, line, StrokeKind::Inside);
        let content_w = 15.0 + 5.0 + galley.size().x;
        let left = badge_x - content_w * 0.5;
        paint_icon(ui, Icon::Zap, Pos2::new(left + 7.5, y), 15.0, warn_ink);
        ui.painter().galley(Pos2::new(left + 20.0, y - galley.size().y * 0.5), galley, warn_ink);
        name_button(ui, &p, &resp, "Turn YOLO off");
        if tooltip(resp, &p, "What the agents want permission for is approved. Click to turn that off.", None).clicked() {
            state.disable_yolo_mode();
        }
        Some(badge)
    } else {
        None
    };
    if alpha <= HUD_FADED + 0.01 {
        return;
    }
    let mut hud = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    hud.set_opacity(alpha);
    let ui = &mut hud;

    let style_max_w = if let Some(badge) = yolo_badge {
        (style_right - (badge.right() + 12.0)).max(56.0)
    } else {
        let min_left_end = rect.left() + 92.0 + toggle_w + 12.0;
        (style_right - min_left_end).max(56.0)
    };
    let style_w = style_picker_width(ui, state, c, style_max_w);
    let right_edge = style_right - style_w;
    let left_limit = yolo_badge.map_or(right_edge - 12.0, |badge| (badge.left() - 12.0).min(right_edge - 12.0));

    let selected = state.selected_agent_id.as_deref().and_then(|id| state.agents.get(id));
    let project = selected.map_or("No agent chosen", |agent| {
        if agent.project_label.trim().is_empty() {
            agent.snapshot.display_title()
        } else {
            agent.project_label.as_str()
        }
    });
    let left_fixed = rect.left() + 22.0 + 24.0 + 56.0 + toggle_w + 4.0;
    let room = (left_limit - left_fixed).clamp(0.0, 260.0);
    let mut x = rect.left() + 22.0;
    if room >= 24.0 {
        let name = truncated_galley(ui.painter(), project, ui_font(Weight::SemiBold, 13.5), c.text, room);
        let width = name.size().x;
        ui.painter().galley(Pos2::new(x, y - name.size().y * 0.5), name, c.text);
        x += width + 24.0;
    } else {
        x += 12.0;
    }
    let agents = [
        (Icon::ChevronLeft, "Previous agent", "[", -1),
        (Icon::ChevronRight, "Next agent", "]", 1),
    ];
    for (icon, tip, key, by) in agents {
        if IconButton::new(icon, tip)
            .tooltip_palette(&p)
            .shortcut(key)
            .show_at(ui, &hud_p, Pos2::new(x, y), id.with(tip))
            .clicked()
        {
            step_agent(state, by);
        }
        x += 28.0;
    }

    let toggle = Rect::from_center_size(Pos2::new(x + toggle_w * 0.5 + 2.0, y), Vec2::new(toggle_w, ui_row(30.0)));
    if panel::toggle(ui, state, toggle, c) {
        toggle_potato(state);
        ctx.request_repaint();
    }

    // Lay out right-side controls left-to-right so keyboard Tab order matches visual order.
    style_picker(ui, state, Pos2::new(style_right, y), style_max_w, c);
    let mut x = rect.right() - 26.0 - 32.0 * (right_buttons - 1) as f32;
    let mut button = |button: IconButton, name: &str| {
        let response = button.tooltip_palette(&p).show_at(ui, &hud_p, Pos2::new(x, y), id.with(name));
        x += 32.0;
        response
    };
    if show_yolo_btn && button(IconButton::new(Icon::Zap, "Turn YOLO on"), "yolo").clicked() {
        state.request_toggle_yolo_mode();
    }
    let is_record = state.vibe.layout == VibeLayout::Record;
    let (icon, tip) = if is_record {
        (Icon::MessageSquare, "Show the conversation")
    } else if state.vibe.is_potato() {
        (Icon::SlidersHorizontal, "Show the front panel")
    } else {
        (Icon::Disc3, "Show the record")
    };
    if button(IconButton::new(icon, tip).shortcut("T"), "layout").clicked() {
        toggle_layout(state);
    }
    let tip = format!("Mood: {}", state.vibe.band.mood().label());
    if button(IconButton::new(Icon::Palette, &tip).shortcut("V"), "mood").clicked() {
        next_mood(state);
    }
    let is_on = state.vibe.is_sound_on();
    let (icon, tip) = if is_on { (Icon::Volume2, "Mute music") } else { (Icon::VolumeX, "Unmute music") };
    if button(IconButton::new(icon, tip).shortcut("M"), "sound").clicked() {
        set_sound(state, !is_on);
    }
    let hands_free = state.dictation.listen_mode == ListenMode::HandsFree;
    let tip = if hands_free {
        "The microphone stays open. Click to talk with Space instead."
    } else {
        "Keep the microphone open and send when you pause"
    };
    if button(IconButton::new(Icon::MicVocal, tip).shortcut("H").active(hands_free), "hands_free").clicked() {
        toggle_hands_free(&ctx, state);
    }
    if button(IconButton::new(Icon::Type, "Type a message").shortcut("/").active(state.vibe.typing), "type").clicked() {
        state.vibe.typing = !state.vibe.typing;
        state.vibe.focus_typing = state.vibe.typing;
    }
    let minimize = button(
        IconButton::new(Icon::Minimize2, "Minimize Vibe Mode. Keep music playing, right-click for menu.").shortcut("-"),
        "minimize",
    );
    icon_menu(&minimize, state);
    if !state.vibe.active {
        return;
    }
    if minimize.clicked() {
        state.minimize_vibe_mode(&ctx);
        return;
    }
    if button(IconButton::new(Icon::X, "Exit Vibe Mode").shortcut("Esc"), "leave").clicked() {
        state.exit_vibe_mode(&ctx);
    }
}

fn style_picker_spec(ui: &Ui, state: &AppState, max_width: f32) -> (String, bool) {
    let current = state.vibe.band.style();
    let is_random = state.vibe.random.is_enabled();
    let vp_w = ui.ctx().viewport_rect().width();
    let narrow = vp_w < 840.0 || (state.yolo_mode && vp_w < 1040.0) || max_width < 156.0;
    let label = if is_random {
        if narrow { "Random".to_owned() } else { format!("Random · {}", current.label()) }
    } else {
        current.label().to_owned()
    };
    (label, narrow)
}

fn style_picker_width(ui: &Ui, state: &AppState, c: &Colors, max_width: f32) -> f32 {
    let (label, narrow) = style_picker_spec(ui, state, max_width);
    let font = ui_font(Weight::Medium, 13.0);
    let text_w = ui.painter().layout_no_wrap(label, font, c.text).size().x;
    let min_width = if narrow { 72.0 } else { 108.0 };
    let pad = if narrow { 30.0 } else { 54.0 };
    (text_w + pad).max(min_width).min(max_width)
}

fn style_picker(ui: &mut Ui, state: &mut AppState, right: Pos2, max_width: f32, c: &Colors) {
    let current = state.vibe.band.style();
    let is_random = state.vibe.random.is_enabled();
    let (label, narrow) = style_picker_spec(ui, state, max_width);
    let font = ui_font(Weight::Medium, 13.0);
    let width = style_picker_width(ui, state, c, max_width);
    let rect = Rect::from_center_size(right - Vec2::new(width * 0.5, 0.0), Vec2::new(width, ui_row(30.0)));
    let resp =
        ui.interact(rect, Id::unique("vibe_style_button"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| {
        let accessible = if is_random {
            format!("Random, playing {}", current.label())
        } else {
            current.label().to_owned()
        };
        egui::WidgetInfo::labeled(egui::Role::ComboBox, true, accessible)
    });
    let open = egui::Popup::is_id_open(ui.ctx(), Id::unique("vibe_styles"));
    let hot = resp.hovered() || resp.has_focus() || open;
    let ink = if hot { c.accent } else { c.text };
    paint_hover(ui, &state.palette, resp.id, rect, CornerRadius::same(6), hot);
    crate::ui::widgets::paint_focus_ring(ui, &state.palette, rect, &resp);
    if !narrow {
        let bar_color = if state.vibe.is_sound_on() { c.accent } else { state.palette.dimmed(c.muted, 0.55) };
        for (i, h) in [3.0, 6.0, 4.0, 7.0, 2.5].into_iter().enumerate() {
            ui.painter().vline(
                rect.left() + 8.0 + i as f32 * 3.5,
                right.y - h..=right.y + h,
                Stroke::new(2.0, bar_color),
            );
        }
    }
    let text_left = if narrow { rect.left() + 8.0 } else { rect.left() + 30.0 };
    let text_right = right.x - 20.0;
    let label_galley = truncated_galley(ui.painter(), &label, font, ink, (text_right - text_left).max(20.0));
    ui.painter().galley(
        Pos2::new(text_right - label_galley.size().x, right.y - label_galley.size().y * 0.5),
        label_galley,
        ink,
    );
    paint_icon(ui, Icon::ChevronDown, right - Vec2::new(10.0, 0.0), 13.0, ink);
    let tip = if is_random {
        format!("Sound style (Random · {})", current.label())
    } else {
        "Sound style".to_owned()
    };
    let resp = tooltip(resp, &state.palette, &tip, Some("S"));
    egui::Popup::menu(&resp).id(Id::unique("vibe_styles")).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        ui.set_width(ui_row(308.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        let room = (ui.ctx().viewport_rect().height() - 160.0).max(96.0);
        egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
            let p = state.palette.on_own_surface();
            let row_h = ui_row(48.0);
            let title_dy = ui_row(9.0);
            let body_dy = ui_row(10.0);
            let (rand_rect, rand_resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
            let rand_resp = rand_resp.on_hover_cursor(CursorIcon::PointingHand);
            rand_resp.widget_info(|| {
                let rand_accessible = if is_random {
                    format!("Random, playing {}", current.label())
                } else {
                    "Random".to_owned()
                };
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, is_random, rand_accessible)
            });
            let rand_hot = rand_resp.hovered() || rand_resp.has_focus();
            if is_random {
                paint_selection(ui.painter(), &p, rand_rect, 5, selected_fill(&p));
            } else {
                paint_hover(ui, &p, rand_resp.id, rand_rect, CornerRadius::same(5), rand_hot);
            }
            crate::ui::widgets::paint_focus_ring(ui, &p, rand_rect, &rand_resp);
            let rand_p = p.when_selected(is_random);
            let rand_at = rand_rect.left_center() + Vec2::new(10.0, 0.0);
            let rand_desc = if is_random {
                format!("Playing {} · every 8–12 min", current.label())
            } else {
                "Switch style every 8–12 minutes".to_owned()
            };
            let right_pad = if is_random { 30.0 } else { 10.0 };
            let text_room = (rand_rect.width() - 10.0 - right_pad).max(40.0);
            let rand_title = truncated_galley(ui.painter(), "Random", ui_font(Weight::SemiBold, 13.5), rand_p.foreground, text_room);
            let rand_body = truncated_galley(ui.painter(), &rand_desc, ui_font(Weight::Regular, 12.0), rand_p.foreground_muted, text_room);
            ui.painter().galley(
                Pos2::new(rand_at.x, rand_at.y - title_dy - rand_title.size().y * 0.5),
                rand_title,
                rand_p.foreground,
            );
            ui.painter().galley(
                Pos2::new(rand_at.x, rand_at.y + body_dy - rand_body.size().y * 0.5),
                rand_body,
                rand_p.foreground_muted,
            );
            if is_random {
                paint_icon(ui, Icon::Check, rand_rect.right_center() - Vec2::new(15.0, 0.0), 14.0, rand_p.accent_bright);
            }
            if rand_resp.clicked() {
                choose_random_style(state, ui.input(|i| i.time));
                ui.close();
            }
            menu_separator(ui, &p);
            for style in SoundStyle::ALL {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let is_playing = style == current;
                let selected = !is_random && is_playing;
                resp.widget_info(|| {
                    let row_accessible = if is_random && is_playing {
                        format!("{}, playing", style.label())
                    } else {
                        style.label().to_owned()
                    };
                    egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, row_accessible)
                });
                let hot = resp.hovered() || resp.has_focus();
                if selected {
                    paint_selection(ui.painter(), &p, rect, 5, selected_fill(&p));
                } else {
                    paint_hover(ui, &p, resp.id, rect, CornerRadius::same(5), hot);
                }
                crate::ui::widgets::paint_focus_ring(ui, &p, rect, &resp);
                let row_p = p.when_selected(selected);
                let at = rect.left_center() + Vec2::new(10.0, 0.0);
                let title_y = at.y - title_dy;
                let body_y = at.y + body_dy;
                let playing_badge = (is_random && is_playing).then(|| {
                    let ink = row_p.accent_text();
                    (ui.painter().layout_no_wrap("Playing".to_owned(), ui_font(Weight::Medium, 11.0), ink), ink)
                });
                let title_pad = if selected {
                    30.0
                } else if let Some((ref badge, _)) = playing_badge {
                    badge.size().x + 18.0
                } else {
                    10.0
                };
                let body_pad = if selected { 30.0 } else { 10.0 };
                let title_galley = truncated_galley(
                    ui.painter(),
                    style.label(),
                    ui_font(Weight::SemiBold, 13.5),
                    row_p.foreground,
                    (rect.width() - 10.0 - title_pad).max(40.0),
                );
                let body_galley = truncated_galley(
                    ui.painter(),
                    style.description(),
                    ui_font(Weight::Regular, 12.0),
                    row_p.foreground_muted,
                    (rect.width() - 10.0 - body_pad).max(40.0),
                );
                ui.painter().galley(
                    Pos2::new(at.x, title_y - title_galley.size().y * 0.5),
                    title_galley,
                    row_p.foreground,
                );
                ui.painter().galley(
                    Pos2::new(at.x, body_y - body_galley.size().y * 0.5),
                    body_galley,
                    row_p.foreground_muted,
                );
                if selected {
                    paint_icon(ui, Icon::Check, rect.right_center() - Vec2::new(15.0, 0.0), 14.0, row_p.accent_bright);
                } else if let Some((badge, ink)) = playing_badge {
                    ui.painter().galley(
                        Pos2::new(rect.right() - 10.0 - badge.size().x, title_y - badge.size().y * 0.5),
                        badge,
                        ink,
                    );
                }
                if resp.clicked() {
                    choose_style(state, style, ui.input(|i| i.time));
                    ui.close();
                }
            }
        });
        let p = state.palette.on_own_surface();
        menu_separator(ui, &p);
        let enabled = state.vibe.band.style() != SoundStyle::Classic;
        let mut changed = false;
        egui::Frame::new().inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(ui_row(20.0));
                    let ink = if enabled { p.foreground } else { p.foreground_muted };
                    ui.label(RichText::new("Sync to Resources").font(ui_font(Weight::SemiBold, 13.5)).color(ink));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        changed = toggle_switch(ui, &p, &mut state.vibe.sync_resources, "Sync to Resources");
                    });
                });
            });
        });
        if changed {
            state.vibe.next_sample = 0.0;
            keep_taste(state);
        }
        let detail = if !enabled {
            "Classic uses the original mix."
        } else if !state.sees_processes() {
            "Available with a local Resources monitor."
        } else {
            "CPU adds accents, memory widens the stereo field and disk activity adds echo."
        };
        egui::Frame::new().inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 7 }).show(ui, |ui| {
            // Plain label would stretch to menu width.
            let font = ui_font(Weight::Regular, 12.0);
            let galley = wrapped_galley(ui, detail, font, p.foreground_muted, ui.available_width());
            ui.label(galley);
        });
    });
}

// ---------------------------------------------------------------------------
// Minimized dock orb & transitions
// ---------------------------------------------------------------------------

fn default_dock_rect(screen: Rect) -> Rect {
    let center = Pos2::new((screen.left() + 72.0).min(screen.center().x), screen.bottom() - 22.0).round();
    Rect::from_center_size(center, Vec2::splat(DOCK_ORB_SIZE))
}

/// Keeps daemon timelines, mic hush, and optional resource sync alive while Vibe Mode is minimized,
/// without running any fullscreen sky, GPU shader, or panel work.
pub fn tick_minimized(ctx: &egui::Context, state: &mut AppState, now: f64) {
    if !state.vibe.minimized {
        return;
    }
    state.vibe.band.hush(state.dictation.is_recording());
    follow_working(state);
    tick_random_style(ctx, state, now);
    if now >= state.vibe.next_sample || state.processes.has_pending() {
        state.vibe.next_sample = now + 1.0;
        state.poll_processes(ctx);
        let monitor = &state.processes;
        let load = monitor
            .history
            .back()
            .filter(|_| state.vibe.tracks_resources() && monitor.is_active())
            .map(|&sample| Load::from_sample(sample, monitor.snapshot.cores, monitor.snapshot.total_memory))
            .unwrap_or_default();
        state.vibe.band.set_load(load);
    }
}

pub(super) fn orb_listening(state: &AppState) -> bool {
    state.vibe.minimized && matches!(state.dictation.phase, DictationPhase::Listening | DictationPhase::Recording)
}

/// Pure 2D lightweight mini Vibe orb painted with minimal CPU shapes (zero GPU shader work).
#[allow(clippy::too_many_arguments)]
fn paint_mini_orb(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    c: Colors,
    elapsed: Option<f64>,
    level: f32,
    fade: f32,
    hot: bool,
    closing: bool,
    listening: bool,
) {
    let alpha = fade.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }
    let r = radius * if closing { 0.65 + 0.35 * alpha } else { 1.0 };
    let (pulse, angle) = elapsed.map_or((0.35, 0.65), |seconds| {
        let phase = seconds * if listening { 3.2 } else { 1.4 };
        (0.5 + 0.5 * phase.sin() as f32, (seconds * 1.6).rem_euclid(std::f64::consts::TAU) as f32)
    });
    let breath = if listening { 0.35 + 0.65 * pulse } else { 0.55 * pulse };
    let energy = (0.65 * level + breath).min(1.0);

    // Soft outer mood aura.
    let aura_alpha = (0.14 + 0.16 * energy + if hot { 0.08 } else { 0.0 }) * alpha;
    painter.circle_filled(center, r + 1.2 + 2.0 * energy, c.accent.gamma_multiply(aura_alpha));

    // Vinyl disc body, inner groove, and luminous rim.
    painter.circle_filled(center, r, c.on_label.gamma_multiply(alpha));
    painter.circle_stroke(center, r * 0.64, Stroke::new(0.8, c.label.gamma_multiply(0.34 * alpha)));
    painter.circle_stroke(
        center,
        r,
        Stroke::new(1.2, c.accent.gamma_multiply((0.72 + 0.28 * energy) * alpha)),
    );

    // Two orbiting groove glints that spin gently while Motion is on.
    let bright = c.label.lerp_to_gamma(Color32::WHITE, 0.35).gamma_multiply(0.92 * alpha);
    painter.circle_filled(around(center, r * 0.64, angle), 1.3, bright);
    painter.circle_filled(around(center, r * 0.64, angle + PI * 1.15), 1.0, c.label.gamma_multiply(0.65 * alpha));

    if listening {
        painter.circle_stroke(center, r + 2.0, Stroke::new(1.0, c.accent.gamma_multiply(0.8 * alpha)));
    }
    // Center record label and spindle dot.
    painter.circle_filled(center, (r * 0.32).max(2.2), c.label.gamma_multiply(alpha));
    painter.circle_filled(center, (r * 0.11).max(0.8), c.on_label.gamma_multiply(alpha));
}

/// Pure 2D Vibe disc used during Minimize and Restore transitions (zero GPU shader work).
fn paint_transition_disc(painter: &Painter, center: Pos2, radius: f32, c: Colors, time: f64, alpha: f32) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 || radius <= 0.5 {
        return;
    }
    let glow_width = (radius * 0.12).clamp(2.0, 26.0);
    painter.circle_filled(center, radius + glow_width, c.label.gamma_multiply(0.14 * alpha));
    painter.circle_filled(center, radius, c.on_label.gamma_multiply(alpha));
    for frac in [0.44, 0.62, 0.80] {
        painter.circle_stroke(center, radius * frac, Stroke::new(1.0, c.label.gamma_multiply(0.24 * alpha)));
    }
    painter.circle_stroke(center, radius, Stroke::new((radius * 0.02).clamp(1.2, 3.0), c.label.gamma_multiply(0.85 * alpha)));
    let angle = (time as f32) * 1.6;
    let glint_r = (radius * 0.035).clamp(1.3, 5.0);
    let bright = c.label.lerp_to_gamma(Color32::WHITE, 0.35).gamma_multiply(0.9 * alpha);
    painter.circle_filled(around(center, radius * 0.62, angle), glint_r, bright);
    let label_r = (radius * 0.22).clamp(2.4, 72.0);
    painter.circle_filled(center, label_r, c.label.gamma_multiply(alpha));
    painter.circle_filled(center, (label_r * 0.22).clamp(0.8, 7.0), c.on_label.gamma_multiply(alpha));
}

pub(super) fn paint_dock_orb_in_zen_flight(painter: &Painter, state: &AppState, p: &Palette, center: Pos2) {
    let colors = Colors::new(state.vibe.dock_mood(), p);
    paint_mini_orb(painter, center.round(), 8.5, colors, None, 0.0, 1.0, false, false, orb_listening(state));
}

/// Renders the minimized Vibe Mode dock orb in the footer (replacing the Vibe disc button) or top bar.
pub fn show_dock_orb(ui: &mut Ui, state: &mut AppState, p: &Palette, center: Pos2, id: Id) {
    if !state.vibe.shows_dock_orb() {
        return;
    }
    let center = center.round();
    let rect = Rect::from_center_size(center, Vec2::splat(DOCK_ORB_SIZE));
    state.vibe.dock_rect = Some(rect);

    let now = ui.input(|i| i.time);
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    crate::render_cache::record_widget(&resp);
    crate::render_cache::record_tooltip_rect(rect);

    let closing = !state.vibe.minimized;
    let music_on = state.vibe.is_sound_on() || state.vibe.fading_out.is_some();
    let listening = !closing && orb_listening(state);
    let aria_label = if closing {
        "Vibe Mode closing"
    } else if listening {
        "Vibe Mode minimized, microphone listening"
    } else if music_on {
        "Vibe Mode minimized, music playing"
    } else {
        "Vibe Mode minimized, muted"
    };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), true, aria_label));

    let hot = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    paint_hover(ui, p, resp.id, rect, CornerRadius::same(6), hot);
    paint_focus_ring(ui, p, rect, &resp);

    let in_flight = match state.vibe.transition {
        Some(Transition::Minimize { started, .. }) if motion::is_on() => {
            ((now - started) / MINIMIZE_DURATION).clamp(0.0, 1.0) < 0.88
        }
        _ => false,
    };

    if !in_flight {
        let mood = state.vibe.dock_mood();
        let c = Colors::new(mood, p);
        let orb_band = if let Some(fading) = &state.vibe.fading_out {
            Arc::clone(&fading.band)
        } else {
            Arc::clone(&state.vibe.band)
        };
        let radius = 8.5;
        if motion::effect(motion::Effect::AmbientMotion) {
            crate::render_cache::mark_unbaked();
            let started = state.vibe.orb_started;
            pane::moving(ui.painter(), rect.expand(3.0), now, move |painter, _| {
                let elapsed = motion::now() - started;
                let level = orb_band.level();
                let fade = if closing { orb_band.fade() } else { 1.0 };
                paint_mini_orb(painter, center, radius, c, Some(elapsed), level, fade, hot, closing, listening);
            });
        } else {
            let fade = if closing { orb_band.fade() } else { 1.0 };
            paint_mini_orb(ui.painter(), center, radius, c, None, 0.0, fade, hot, closing, listening);
        }
    }

    let tip = if closing {
        "Vibe Mode closing. Click to reopen."
    } else if listening {
        "Vibe Mode minimized (listening). Click to restore, right-click for menu."
    } else if music_on {
        "Vibe Mode minimized (music playing). Click to restore, right-click for menu."
    } else {
        "Vibe Mode minimized (muted). Click to restore, right-click for menu."
    };
    let resp = tooltip(resp, p, tip, None);

    let ctx = ui.ctx().clone();
    icon_menu(&resp, state);
    if resp.clicked() {
        state.enter_vibe_mode(&ctx);
    }
}

/// Paints the fullscreen Enter or Restore animation inside `render_vibe_mode`.
fn paint_fullscreen_transition(ctx: &egui::Context, vibe: &mut VibeState, c: &Colors, now: f64) {
    let Some(transition) = vibe.transition else {
        return;
    };
    let animated = motion::is_on();
    match transition {
        Transition::Enter { started } => {
            let t = ((now - started) / ENTER_DURATION).clamp(0.0, 1.0) as f32;
            if !animated || t >= 1.0 {
                vibe.transition = None;
                return;
            }
            let alpha = 1.0 - smoothstep(t);
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("vibe_enter")));
            painter.rect_filled(ctx.viewport_rect(), 0.0, c.bg.gamma_multiply(alpha));
        }
        Transition::Restore { started, from_center, from_radius } => {
            let t = ((now - started) / RESTORE_DURATION).clamp(0.0, 1.0) as f32;
            if !animated || t >= 1.0 {
                vibe.transition = None;
                return;
            }
            let screen = ctx.viewport_rect();
            let (to_center, to_radius) = vibe.last_record.unwrap_or_else(|| {
                let r = (screen.height().min(screen.width()) * 0.35).clamp(60.0, 260.0);
                (screen.center(), r)
            });
            let e = ease_out_cubic(t);
            let center = from_center.lerp(to_center, e);
            let radius = egui::lerp(from_radius..=to_radius, e);
            let veil_t = ((t - 0.15) / 0.85).clamp(0.0, 1.0);
            let veil_alpha = (1.0 - smoothstep(veil_t)) * 0.92;
            let disc_alpha = 1.0 - smoothstep(((t - 0.55) / 0.45).clamp(0.0, 1.0));
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("vibe_restore")));
            painter.rect_filled(screen, 0.0, c.bg.gamma_multiply(veil_alpha));
            paint_transition_disc(&painter, center, radius, *c, now, disc_alpha);
        }
        Transition::Minimize { .. } => {}
    }
}

/// Paints the exit veil and the minimize-to-dock shrinking disc overlay above the normal UI.
pub fn paint_overlay(ctx: &egui::Context, state: &mut AppState, now: f64) {
    let animated = motion::is_on();
    if let Some(color) = state.vibe.exit_cover(now, animated) {
        ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, Id::unique("vibe_exit")))
            .rect_filled(ctx.viewport_rect(), 0.0, color);
        motion::next_frame(ctx);
    }
    let Some(Transition::Minimize { started, from_center, from_radius, bg, mood }) = state.vibe.transition else {
        return;
    };
    let t = ((now - started) / MINIMIZE_DURATION).clamp(0.0, 1.0) as f32;
    if !animated || t >= 1.0 {
        state.vibe.transition = None;
        state.changes.pane(Pane::Sidebar);
        return;
    }
    let screen = ctx.viewport_rect();
    let target = state.vibe.dock_rect.unwrap_or_else(|| default_dock_rect(screen));
    let target_center = target.center();
    let target_radius = (target.width() * 0.375).max(8.0);
    let e = ease_in_out_cubic(t);
    // Gentle arc downward as the disc shrinks into the dock orb.
    let arc_dip = (t * PI).sin() * 24.0;
    let center = from_center.lerp(target_center, e) + Vec2::new(0.0, arc_dip);
    let radius = egui::lerp(from_radius..=target_radius, e);
    let veil_alpha = (1.0 - smoothstep((t / 0.65).min(1.0))) * 0.92;
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, Id::unique("vibe_minimize")));
    painter.rect_filled(screen, 0.0, bg.gamma_multiply(veil_alpha));
    paint_transition_disc(&painter, center, radius, Colors::new(mood, &state.palette), now, 1.0);
    motion::next_frame(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::protocol::AgentSnapshot;
    use crate::state::AgentEntry;
    use egui::epaint::ClippedShape;
    use serde_json::json;

    type Sent = tokio::sync::mpsc::UnboundedReceiver<UiCommand>;

    /// A window with agent `a` chosen in a tab, and what it sends.
    fn window() -> (AppState, Sent) {
        let config = crate::config::AppConfig::default();
        let theme = crate::theme::ThemeKind::PaseoDark;
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let client = DaemonClientHandle { cmd_tx, event_rx: crossbeam_channel::unbounded().1 };
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let mut state = AppState::new(url, None, theme, fastframe_text::detect(), Some(client), config);
        for (id, status) in [("a", "idle"), ("b", "running")] {
            set_agent(&mut state, json!({"id": id, "title": format!("Agent {id}"), "status": status}));
        }
        state.open_tabs = vec!["a".to_owned()];
        state.selected_agent_id = Some("a".to_owned());
        (state, sent)
    }

    fn set_agent(state: &mut AppState, snapshot: serde_json::Value) {
        let snapshot: AgentSnapshot = serde_json::from_value(snapshot).unwrap();
        state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
    }

    fn frame(ctx: &egui::Context, state: &mut AppState, time: f64, keys: &[Key]) -> Vec<ClippedShape> {
        let key = |&key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        draw(ctx, state, time, keys.iter().map(key).collect())
    }

    fn draw(ctx: &egui::Context, state: &mut AppState, time: f64, events: Vec<egui::Event>) -> Vec<ClippedShape> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        out.shapes
    }

    fn click(ctx: &egui::Context, state: &mut AppState, pos: Pos2) {
        click_at(ctx, state, 5.0, pos);
    }

    fn subscribed(sent: &mut Sent) -> Option<Vec<String>> {
        let mut last = None;
        while let Ok(command) = sent.try_recv() {
            if let UiCommand::SubscribeTimelines { agent_ids } = command {
                last = Some(agent_ids);
            }
        }
        last
    }

    #[test]
    fn only_a_whole_phrase_is_a_voice_command() {
        assert_eq!(voice_command("Leave vibe mode.", false), Some(VoiceCommand::Leave));
        assert_eq!(voice_command("Music off!", false), Some(VoiceCommand::Sound(false)));
        assert_eq!(voice_command("turn the music off in the player component", false), None);
        assert_eq!(voice_command("approve", false), None, "nothing waits");
        assert_eq!(voice_command("Approve.", true), Some(VoiceCommand::Answer(true)));
        assert_eq!(voice_command("deny", true), Some(VoiceCommand::Answer(false)));
        assert_eq!(voice_command("Random sound style.", false), Some(VoiceCommand::RandomStyle));
        assert_eq!(voice_command("Shuffle music!", false), Some(VoiceCommand::RandomStyle));
        assert_eq!(voice_command("enable random music later", false), None);
    }

    #[test]
    fn random_style_persists_switches_on_fake_clock_and_respects_mute_and_close() {
        // Backward compatibility: older saved Taste JSON without `random_style` defaults to false.
        let legacy: Taste = serde_json::from_value(json!({
            "mood": "Ember",
            "style": "Focus",
            "layout": "Record",
            "muted": false,
            "volume": 6,
            "hands_free": false
        }))
        .unwrap();
        assert!(!legacy.random_style);
        assert_eq!(legacy.style, SoundStyle::Focus);

        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        state.vibe.band.set_style(SoundStyle::Orbit);
        state.vibe.random = random::RandomStyle::with_seed(2026);
        choose_random_style(&mut state, 1.0);
        assert!(state.vibe.random.is_enabled());
        assert!(recall::<Taste>(TASTE).unwrap().random_style);
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);

        // First tick records baseline time without switching.
        let interval = state.vibe.random.next_after();
        assert!((random::MIN_SECS..=random::MAX_SECS).contains(&interval));
        let (switched, wait) = state.vibe.tick_random(10.0);
        assert!(!switched);
        assert!((wait.unwrap() - interval).abs() < 1e-6);

        // Before 8-12 min elapses, style must stay Orbit.
        let (switched, _) = state.vibe.tick_random(10.0 + interval - 1.0);
        assert!(!switched);
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);
        assert!(state.vibe.random.pending().is_none());

        // Muting pauses elapsed time and cancels queued boundary switches.
        set_sound(&mut state, false);
        assert_eq!(state.vibe.tick_random(10.0 + interval + 500.0), (false, None));
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);
        set_sound(&mut state, true);

        // Resume: remaining ~1.0s must elapse before queuing the boundary switch.
        let (switched, _) = state.vibe.tick_random(10.0 + interval + 500.0);
        assert!(!switched);
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);
        let due = 10.0 + interval + 501.0;
        let (switched, boundary_wait) = state.vibe.tick_random(due);
        assert!(!switched, "must wait for musical boundary instead of cutting mid-phrase");
        let boundary_wait = boundary_wait.expect("boundary wait returned");
        assert!(boundary_wait > 0.0 && boundary_wait <= Mood::Aurora.key_for(SoundStyle::Orbit).chord_secs());
        let (target, _) = state.vibe.random.pending().expect("pending transition queued");
        assert_ne!(target, SoundStyle::Orbit);
        assert!(state.vibe.band.pending_style().is_some());

        // Setting volume to 0 pauses and cancels the pending musical boundary switch.
        change_volume(&mut state, -(MAX_VOLUME as i8), due + 0.1);
        assert_eq!(state.vibe.band.volume(), 0);
        assert!(state.vibe.random.pending().is_none());
        assert!(state.vibe.band.pending_style().is_none());
        assert_eq!(state.vibe.tick_random(due + 60.0), (false, None));
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);

        // Restore volume, finish the interval and cross the musical boundary cleanly.
        change_volume(&mut state, 6, due + 60.0);
        let (switched, _) = state.vibe.tick_random(due + 60.0);
        assert!(!switched);
        let (switched, boundary_wait) = state.vibe.tick_random(due + 60.0);
        assert!(!switched);
        let (target, switch_at) = state.vibe.random.pending().expect("pending transition re-queued");
        assert!(boundary_wait.unwrap() > 0.0);
        let (switched, next_wait) = state.vibe.tick_random(switch_at);
        assert!(switched);
        assert_eq!(state.vibe.band.style(), target);
        assert_ne!(target, SoundStyle::Orbit);
        assert!((random::MIN_SECS..=random::MAX_SECS).contains(&next_wait.unwrap()));

        // Persists across exit/re-enter (simulated restart), and does not fire while closed.
        keep_taste(&state);
        state.exit_vibe_mode(&ctx);
        assert!(!state.vibe.is_running());
        assert!(!state.vibe.random.is_enabled());
        assert_eq!(state.vibe.tick_random(switch_at + 10_000.0), (false, None));
        state.enter_vibe_mode(&ctx);
        assert!(state.vibe.random.is_enabled());
        assert_eq!(state.vibe.band.style(), target);

        // Also advances when minimized (dock orb).
        state.minimize_vibe_mode(&ctx);
        assert!(state.vibe.minimized);
        state.vibe.random = random::RandomStyle::with_seed(99);
        state.vibe.random.enable();
        let min_interval = state.vibe.random.next_after();
        frame(&ctx, &mut state, 50.0, &[]);
        frame(&ctx, &mut state, 50.0 + min_interval, &[]);
        let (min_target, min_at) = state.vibe.random.pending().expect("minimized tick should queue boundary");
        assert_ne!(min_target, target);
        frame(&ctx, &mut state, min_at, &[]);
        assert_eq!(state.vibe.band.style(), min_target);

        // Picking any named style disables Random immediately and cancels pending transitions.
        state.enter_vibe_mode(&ctx);
        choose_style(&mut state, SoundStyle::Jazz, min_at + 1.0);
        assert!(!state.vibe.random.is_enabled());
        assert!(state.vibe.band.pending_style().is_none());
        assert_eq!(state.vibe.band.style(), SoundStyle::Jazz);
        assert!(!recall::<Taste>(TASTE).unwrap().random_style);
    }

    #[test]
    fn random_style_menu_shows_playing_style_and_manager_options_toggles_it() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        state.vibe.band.set_style(SoundStyle::Erhu);
        frame(&ctx, &mut state, 1.0, &[]);

        // Open Sound style popup menu and select Random.
        let button = ctx.read_response(Id::unique("vibe_style_button")).unwrap().rect;
        click_at(&ctx, &mut state, 1.1, button.center());
        let shapes = frame(&ctx, &mut state, 1.15, &[]);
        assert!(egui::Popup::is_id_open(&ctx, Id::unique("vibe_styles")));
        let random_pos = find_text(&shapes, "Random").expect("Random row missing in Sound style menu");
        click_at(&ctx, &mut state, 1.2, random_pos);
        assert!(state.vibe.random.is_enabled());
        assert_eq!(state.vibe.band.style(), SoundStyle::Erhu);

        // Re-open menu and confirm button + menu clearly show the playing style.
        let shapes = frame(&ctx, &mut state, 1.3, &[]);
        assert!(find_text(&shapes, "Random · Erhu").is_some(), "HUD button should show current playing style");
        let button = ctx.read_response(Id::unique("vibe_style_button")).unwrap().rect;
        click_at(&ctx, &mut state, 1.4, button.center());
        let shapes = frame(&ctx, &mut state, 1.45, &[]);
        assert!(find_text(&shapes, "Playing Erhu · every 8–12 min").is_some());
        assert!(find_text(&shapes, "Playing").is_some());

        // Clicking a named style turns Random off immediately.
        let drive_pos = find_text(&shapes, "Drive").expect("Drive row missing");
        click_at(&ctx, &mut state, 1.5, drive_pos);
        assert!(!state.vibe.random.is_enabled());
        assert_eq!(state.vibe.band.style(), SoundStyle::Drive);

        // Manager API accepts "Random", returns both selected and playing style, and allows syncResources.
        let reply = manager_options(&mut state, &ctx, &json!({"musicStyle": "Random", "syncResources": true}))
            .expect("manager_options should accept Random");
        assert_eq!(reply["musicStyle"], "Random");
        assert_eq!(reply["currentStyle"], "Drive");
        assert!(state.vibe.random.is_enabled());

        // Manager API picking a named style disables Random.
        let reply = manager_options(&mut state, &ctx, &json!({"musicStyle": "Classic"}))
            .expect("manager_options should accept Classic");
        assert_eq!(reply["musicStyle"], "Classic");
        assert_eq!(reply["currentStyle"], "Classic");
        assert!(!state.vibe.random.is_enabled());
        assert!(manager_options(&mut state, &ctx, &json!({"syncResources": true})).is_err());
    }

    #[test]
    fn vibe_exit_cover_fades_and_respects_the_animation_setting() {
        const {
            assert!(EXIT_DURATION > 0.24, "exit transition should be slower than the previous 0.24s");
            assert!(ENTER_DURATION >= 0.4, "enter transition should be calm and deliberate");
        }
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = true;
        state.enter_vibe_mode(&ctx);
        assert!(state.vibe.is_transitioning(), "entering with motion on starts an enter transition");
        state.exit_vibe_mode(&ctx);

        let now = ctx.input(|i| i.time);
        assert!(!state.vibe.active);
        assert_eq!(state.vibe.exit_cover(now, true).unwrap().a(), 255);
        // Past the old 0.24s duration, the slower exit cover is still fading smoothly.
        let still_fading = state.vibe.exit_cover(now + 0.25, true).unwrap().a();
        assert!(still_fading > 0 && still_fading < 255, "alpha at 0.25s: {still_fading}");
        let halfway = state.vibe.exit_cover(now + EXIT_DURATION * 0.5, true).unwrap().a();
        assert!(halfway > 0 && halfway < still_fading, "alpha should decrease smoothly: {halfway} vs {still_fading}");
        assert!(state.vibe.exit_cover(now + EXIT_DURATION + 0.01, true).is_none());
        assert!(!state.vibe.is_exiting());

        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        assert!(!state.vibe.is_transitioning(), "enter transition skips decorative motion when off");
        state.exit_vibe_mode(&ctx);
        assert!(!state.vibe.is_exiting());
    }

    #[test]
    fn audio_fade_out_ramps_smoothly_and_tears_down_player_only_at_zero() {
        use std::sync::atomic::Ordering;

        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = true;
        state.enter_vibe_mode(&ctx);
        let (player, stop) = Player::silent();
        state.vibe.player = Some(player);
        state.vibe.audio_enabled = true;
        let band = Arc::clone(&state.vibe.band);
        assert_eq!(band.fade(), 1.0);
        assert!(!stop.load(Ordering::Relaxed));

        // Drive one frame at t=1.0, then exit at t=1.0.
        frame(&ctx, &mut state, 1.0, &[]);
        state.exit_vibe_mode(&ctx);
        assert!(!state.vibe.active);
        assert!(state.vibe.is_fading_audio());
        assert!(!stop.load(Ordering::Relaxed), "player must not stop abruptly on exit");

        // A large stall delta is clamped to MAX_FADE_DT so audio never cuts out in one frame.
        state.vibe.tick_audio(10.0);
        assert!(state.vibe.is_fading_audio());
        assert!(!stop.load(Ordering::Relaxed));
        let after_stall = band.fade();
        assert!(after_stall > 0.7 && after_stall < 1.0, "clamped stall fade: {after_stall}");

        // Step smoothly until completion and verify monotonic decay and teardown only at 0.
        let mut prev = after_stall;
        let mut t = 10.0;
        while state.vibe.is_fading_audio() {
            assert!(!stop.load(Ordering::Relaxed), "player must stay alive while fading");
            t += 0.08;
            state.vibe.tick_audio(t);
            let cur = band.fade();
            assert!(cur <= prev, "fade must decrease monotonically: {cur} <= {prev}");
            prev = cur;
        }
        assert_eq!(band.fade(), 0.0);
        assert_eq!(band.score().gain, 0.0);
        assert!(stop.load(Ordering::Relaxed), "player must be dropped once fade completes");

        // Even with decorative motion off, music still fades out smoothly.
        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        let (player2, stop2) = Player::silent();
        state.vibe.player = Some(player2);
        state.vibe.audio_enabled = true;
        let band2 = Arc::clone(&state.vibe.band);
        state.exit_vibe_mode(&ctx);
        assert!(!state.vibe.is_exiting(), "visual exit cover skipped with motion off");
        assert!(state.vibe.is_fading_audio(), "audio still fades out smoothly with motion off");
        assert!(!stop2.load(Ordering::Relaxed));
        let mut t2 = ctx.input(|i| i.time);
        while state.vibe.is_fading_audio() {
            t2 += 0.09;
            state.vibe.tick_audio(t2);
        }
        assert_eq!(band2.fade(), 0.0);
        assert!(stop2.load(Ordering::Relaxed));
    }

    #[test]
    fn reentering_during_audio_fade_out_reuses_player_and_fades_back_in() {
        use std::sync::atomic::Ordering;

        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        remember(
            TASTE,
            json!({"mood":"Aurora","layout":"Record","muted":false,"volume":6,"hands_free":false}),
        );
        state.enter_vibe_mode(&ctx);
        let (player, stop) = Player::silent();
        state.vibe.player = Some(player);
        state.vibe.audio_enabled = true;
        let original_band = Arc::clone(&state.vibe.band);

        frame(&ctx, &mut state, 2.0, &[]);
        state.exit_vibe_mode(&ctx);
        // Advance roughly halfway through fade-out.
        for step in 1..=4 {
            state.vibe.tick_audio(2.0 + 0.09 * f64::from(step));
        }
        let mid_fade = original_band.fade();
        assert!(mid_fade > 0.1 && mid_fade < 0.9, "mid-fade gain: {mid_fade}");
        assert!(!stop.load(Ordering::Relaxed));

        // Re-enter Vibe Mode mid-fade-out.
        state.enter_vibe_mode(&ctx);
        assert!(state.vibe.active);
        assert!(!stop.load(Ordering::Relaxed), "existing player must be reused without overlap or drop");
        assert!(Arc::ptr_eq(&state.vibe.band, &original_band), "same Band must be reused seamlessly");
        assert!(state.vibe.fading_out.is_none());
        assert!(state.vibe.audio_fade.is_some());

        // Advance fade-in back up to full gain.
        let mut t = ctx.input(|i| i.time);
        let mut prev = state.vibe.band.fade();
        while state.vibe.is_fading_audio() {
            t += 0.08;
            state.vibe.tick_audio(t);
            let cur = state.vibe.band.fade();
            assert!(cur >= prev, "fade-in must rise monotonically: {cur} >= {prev}");
            prev = cur;
        }
        assert_eq!(state.vibe.band.fade(), 1.0);
        assert!(!stop.load(Ordering::Relaxed));
    }

    #[test]
    fn minimize_to_dock_orb_keeps_music_bypasses_gpu_sky_and_restores_seamlessly() {
        use std::sync::atomic::Ordering;

        let ctx = egui::Context::default();
        set_target_format(&ctx, eframe::wgpu::TextureFormat::Rgba8Unorm);
        let (mut state, _sent) = window();
        state.config.animate_interface = true;
        state.show_left_sidebar = true;
        remember(
            TASTE,
            json!({"mood":"Aurora","layout":"Record","muted":false,"volume":6,"hands_free":false}),
        );
        state.enter_vibe_mode(&ctx);
        let (player, stop) = Player::silent();
        state.vibe.player = Some(player);
        state.vibe.audio_enabled = true;
        let band = Arc::clone(&state.vibe.band);

        let has_gpu_callback = |shapes: &[ClippedShape]| shapes.iter().any(|s| matches!(s.shape, Shape::Callback(_)));

        // Fullscreen Vibe Mode runs the GPU sky pipeline.
        let shapes = frame(&ctx, &mut state, 1.0, &[]);
        assert!(has_gpu_callback(&shapes), "fullscreen Vibe Mode should run GPU sky");

        // Minimize via shortcut key '-'.
        frame(&ctx, &mut state, 1.1, &[Key::Minus]);
        assert!(!state.vibe.active);
        assert!(state.vibe.minimized);
        assert!(state.vibe.is_running());
        assert!(state.vibe.shows_dock_orb());
        assert!(state.vibe.is_transitioning(), "minimize fly animation should start");
        assert!(!stop.load(Ordering::Relaxed), "music must keep playing while minimized");
        assert_eq!(band.fade(), 1.0);

        // During minimize fly animation AND once settled minimized, zero GPU sky shaders run.
        let mid_shapes = frame(&ctx, &mut state, 1.3, &[]);
        assert!(!has_gpu_callback(&mid_shapes), "GPU sky must not run during minimize fly animation");
        let settled_shapes = frame(&ctx, &mut state, 2.0, &[]);
        assert!(!has_gpu_callback(&settled_shapes), "GPU sky must not run while minimized");
        assert!(!state.vibe.is_transitioning(), "minimize fly animation should settle");

        let dock_rect = state.vibe.dock_rect.expect("dock orb must be laid out in the sidebar footer");
        assert!(dock_rect.width() >= DOCK_ORB_SIZE - 1.0);

        // Left-clicking the dock orb restores fullscreen Vibe Mode without restarting music.
        click(&ctx, &mut state, dock_rect.center());
        assert!(state.vibe.active);
        assert!(!state.vibe.minimized);
        assert!(!stop.load(Ordering::Relaxed), "restoring must keep music playing seamlessly");
        assert!(Arc::ptr_eq(&state.vibe.band, &band));
        assert!(state.vibe.is_transitioning(), "restore expand transition should start");

        // Fullscreen GPU sky resumes after restore.
        let restored_shapes = frame(&ctx, &mut state, 5.2, &[]);
        assert!(has_gpu_callback(&restored_shapes), "GPU sky should resume once restored");
    }

    fn click_at(ctx: &egui::Context, state: &mut AppState, time: f64, pos: Pos2) {
        pointer_click(ctx, state, time, pos, egui::PointerButton::Primary);
    }

    fn pointer_click(ctx: &egui::Context, state: &mut AppState, time: f64, pos: Pos2, button: egui::PointerButton) {
        draw(ctx, state, time, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            draw(
                ctx,
                state,
                time,
                vec![egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    }

    fn right_click(ctx: &egui::Context, state: &mut AppState, time: f64, pos: Pos2) -> Vec<ClippedShape> {
        pointer_click(ctx, state, time, pos, egui::PointerButton::Secondary);
        frame(ctx, state, time + 0.02, &[])
    }

    fn find_text(shapes: &[ClippedShape], label: &str) -> Option<Pos2> {
        shapes.iter().find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    }

    #[test]
    fn minimized_orb_breathes_only_with_motion() {
        use crate::ui::widgets::take_animated;
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.vibe.minimized = true;
        let p = state.palette;
        let mut paint = |time, on, listening| {
            motion::tick(time, on);
            state.dictation.phase = if listening { DictationPhase::Listening } else { DictationPhase::Muted };
            take_animated();
            let mut out = ctx.run_ui(Default::default(), |ui| {
                show_dock_orb(ui, &mut state, &p, Pos2::new(50.0, 50.0), Id::unique("orb"));
            });
            out.textures_delta.clear();
            assert_eq!(take_animated(), on);
            out.shapes.into_iter().filter_map(|c| match c.shape {
                Shape::Circle(circle) => Some(circle.radius),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let still = paint(1.0, false, false);
        assert!(!still.is_empty());
        assert_eq!(still, paint(2.0, false, false));
        assert_ne!(still, paint(3.0, false, true));
        let idle = paint(4.0, true, false);
        let next = paint(60.0, true, false);
        assert_ne!(idle, next);
        assert!((idle[0] - next[0]).abs() < 0.1, "a stall advances only one clamped step");
    }

    #[test]
    fn vibe_icon_menu_opens_from_keyboard_and_escape_keeps_fullscreen() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        frame(&ctx, &mut state, 1.0, &[]);
        let id = Id::unique("vibe_hud").with("minimize");
        ctx.memory_mut(|m| m.request_focus(id));
        draw(&ctx, &mut state, 1.1, vec![egui::Event::Key {
            key: Key::F10,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }]);
        let shapes = frame(&ctx, &mut state, 1.2, &[]);
        assert!(find_text(&shapes, "Minimize to orb").is_some());
        frame(&ctx, &mut state, 1.3, &[Key::Escape]);
        assert!(!menu::hud_open(&ctx));
        assert!(state.vibe.active);
    }

    #[test]
    fn vibe_launch_buttons_offer_the_menu_before_entry() {
        for sidebar in [true, false] {
            let ctx = egui::Context::default();
            let (mut state, _sent) = window();
            state.config.animate_interface = false;
            state.show_left_sidebar = sidebar;
            frame(&ctx, &mut state, 1.0, &[]);
            let pos = state.vibe.dock_rect.unwrap().center();
            let shapes = right_click(&ctx, &mut state, 1.2, pos);
            assert!(!state.vibe.is_running());
            let start = find_text(&shapes, "Start Vibe Mode").unwrap();
            click_at(&ctx, &mut state, 1.4, start);
            assert!(state.vibe.active);
        }
    }

    #[test]
    fn orb_submenus_change_preferences_and_agent_without_restoring() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.show_left_sidebar = true;
        remember(TASTE, json!({"mood":"Ember","layout":"Record","muted":true,"volume":6,"hands_free":false}));
        state.enter_vibe_mode(&ctx);
        state.minimize_vibe_mode(&ctx);
        frame(&ctx, &mut state, 1.0, &[]);
        let dock = state.vibe.dock_rect.unwrap();
        let mut time = 2.0;
        let mut pick = |state: &mut AppState, submenu: &str, label: &str| {
            let menu = right_click(&ctx, state, time, dock.center());
            assert!(state.vibe.minimized && !state.vibe.active);
            assert!(ctx.dragged_id().is_none());
            assert_eq!(state.vibe.dock_rect, Some(dock));
            let row = find_text(&menu, submenu).unwrap();
            draw(&ctx, state, time + 0.1, vec![egui::Event::PointerMoved(row)]);
            let shapes = frame(&ctx, state, time + 0.4, &[]);
            let pos = find_text(&shapes, label).unwrap_or_else(|| panic!("missing {label}"));
            assert!(ctx.viewport_rect().contains(pos));
            click_at(&ctx, state, time + 0.5, pos);
            assert!(state.vibe.minimized && !state.vibe.active);
            time += 1.0;
        };
        pick(&mut state, "Voice", "Mute output while dictating");
        assert!(!state.config.mute_output_while_dictating);
        assert!(!state.dictation.mute_output_while_dictating());
        pick(&mut state, "Voice", "Hands-free (send on pause)");
        assert_eq!(state.dictation.listen_mode, ListenMode::HandsFree);
        assert!(!state.dictation.is_active());
        pick(&mut state, "Appearance", "Aurora");
        assert_eq!(state.vibe.band.mood(), Mood::Aurora);
        assert!(recall::<Taste>(TASTE).unwrap().hands_free);
        pick(&mut state, "Agent", "Agent b");
        assert_eq!(state.selected_agent_id.as_deref(), Some("b"));
        let menu = right_click(&ctx, &mut state, 7.0, dock.center());
        let settings = find_text(&menu, "Open Voice & Vibe settings").unwrap();
        click_at(&ctx, &mut state, 7.1, settings);
        assert!(state.vibe.minimized);
        assert_eq!(state.active_view, ActiveView::Settings);
    }

    #[test]
    fn dock_orb_context_menu_restores_and_ends_vibe_mode_with_smooth_fade() {
        use std::sync::atomic::Ordering;

        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let (mut state, _sent) = window();
        state.config.animate_interface = true;
        state.show_left_sidebar = true;
        remember(
            TASTE,
            json!({"mood":"Ember","layout":"Record","muted":false,"volume":6,"hands_free":false}),
        );
        state.enter_vibe_mode(&ctx);
        let (player, stop) = Player::silent();
        state.vibe.player = Some(player);
        state.vibe.audio_enabled = true;
        let band = Arc::clone(&state.vibe.band);

        frame(&ctx, &mut state, 1.0, &[]);
        state.minimize_vibe_mode(&ctx);
        frame(&ctx, &mut state, 2.0, &[]);
        let dock_pos = state.vibe.dock_rect.expect("dock orb rect").center();

        // Right-click dock orb -> Restore reopens fullscreen Vibe Mode.
        let menu_shapes = right_click(&ctx, &mut state, 2.1, dock_pos);
        let restore_pos = find_text(&menu_shapes, "Restore Vibe Mode").expect("Restore menu row");
        assert!(find_text(&menu_shapes, "Exit Vibe Mode").is_some(), "Exit Vibe Mode menu row");
        click_at(&ctx, &mut state, 2.2, restore_pos);
        assert!(state.vibe.active && !state.vibe.minimized);
        assert!(!stop.load(Ordering::Relaxed));

        frame(&ctx, &mut state, 3.0, &[]);
        let min_btn = ctx.read_response(Id::unique("vibe_hud").with("minimize")).expect("HUD minimize button").rect;
        let menu = right_click(&ctx, &mut state, 3.1, min_btn.center());
        let minimize = find_text(&menu, "Minimize to orb").unwrap();
        click_at(&ctx, &mut state, 3.2, minimize);
        assert!(!state.vibe.active && state.vibe.minimized);
        frame(&ctx, &mut state, 4.0, &[]);
        let dock_pos = state.vibe.dock_rect.expect("dock orb rect").center();
        let menu_shapes = right_click(&ctx, &mut state, 4.1, dock_pos);
        let end_pos = find_text(&menu_shapes, "Exit Vibe Mode").expect("Exit Vibe Mode menu row");
        click_at(&ctx, &mut state, 4.2, end_pos);

        assert!(!state.vibe.active);
        assert!(!state.vibe.minimized);
        assert!(state.vibe.is_fading_audio(), "Exit Vibe Mode must start smooth audio fade-out");
        assert!(!stop.load(Ordering::Relaxed), "player stays alive while fading out");
        assert!(state.vibe.shows_dock_orb(), "orb stays visible while fading out with motion on");

        // Advance frames until audio fade completes.
        let mut t = 4.3;
        while state.vibe.is_fading_audio() {
            t += 0.08;
            frame(&ctx, &mut state, t, &[]);
        }
        assert_eq!(band.fade(), 0.0);
        assert!(stop.load(Ordering::Relaxed), "player torn down after fade finishes");
        assert!(!state.vibe.shows_dock_orb(), "orb removed once faded/closed");
    }

    #[test]
    fn hidden_window_still_finishes_audio_fade_out() {
        use std::sync::atomic::Ordering;

        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        let (player, stop) = Player::silent();
        state.vibe.player = Some(player);
        state.vibe.audio_enabled = true;
        let band = Arc::clone(&state.vibe.band);

        state.exit_vibe_mode(&ctx);
        assert!(state.vibe.is_fading_audio());
        for _ in 0..20 {
            if let Some(fading) = &mut state.vibe.fading_out {
                fading.fade.last_instant = Instant::now() - Duration::from_millis(80);
            }
            state.vibe.tick_hidden();
            if !state.vibe.is_fading_audio() {
                break;
            }
        }
        assert!(!state.vibe.is_fading_audio());
        assert_eq!(band.fade(), 0.0);
        assert!(stop.load(Ordering::Relaxed));
    }

    #[test]
    fn vibe_mode_leaves_yolo_mode_unchanged() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        assert!(!state.yolo_mode);
        state.exit_vibe_mode(&ctx);
        assert!(!state.yolo_mode);

        // If YOLO was already on, Vibe Mode keeps it on.
        state.enable_yolo_mode();
        state.enter_vibe_mode(&ctx);
        assert!(state.yolo_mode);
        state.exit_vibe_mode(&ctx);
        assert!(state.yolo_mode);

        // Toggling YOLO inside Vibe Mode persists after exiting.
        state.enter_vibe_mode(&ctx);
        state.disable_yolo_mode();
        state.exit_vibe_mode(&ctx);
        assert!(!state.yolo_mode);

        state.enter_vibe_mode(&ctx);
        state.enable_yolo_mode();
        state.exit_vibe_mode(&ctx);
        assert!(state.yolo_mode);
    }

    #[test]
    fn entries_of_all_working_agents_are_asked_for_meanwhile() {
        let ctx = egui::Context::default();
        let (mut state, mut sent) = window();
        state.enter_vibe_mode(&ctx);
        frame(&ctx, &mut state, 1.0, &[]);
        assert_eq!(subscribed(&mut sent), Some(vec!["a".to_owned(), "b".to_owned()]));
        frame(&ctx, &mut state, 1.1, &[]);
        assert_eq!(subscribed(&mut sent), None, "once is enough");
        state.exit_vibe_mode(&ctx);
        assert_eq!(subscribed(&mut sent), Some(vec!["a".to_owned()]));
    }

    #[test]
    fn fifty_agents_are_reachable_on_the_record_and_panel() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.agents.clear();
        for n in 0..50 {
            set_agent(&mut state, json!({"id": format!("a{n}"), "title": format!("Job {n}"), "status":"running"}));
        }
        state.selected_agent_id = Some("a0".into());
        state.open_tabs = vec!["a0".into()];
        state.enter_vibe_mode(&ctx);
        let all = grooves(&state);
        assert_eq!(all.len(), 50);
        assert_eq!(state.vibe.band.score().working, 50);
        state.select_agent(all[9].id.clone());
        frame(&ctx, &mut state, 1.0, &[Key::CloseBracket]);
        assert_eq!(state.selected_agent_id.as_ref(), Some(&all[10].id));
        frame(&ctx, &mut state, 1.1, &[Key::P]);
        frame(&ctx, &mut state, 1.2, &[Key::PageUp]);
        assert_eq!(state.selected_agent_id.as_ref(), Some(&all[0].id));
        frame(&ctx, &mut state, 1.3, &[Key::OpenBracket]);
        assert_eq!(state.selected_agent_id.as_ref(), Some(&all[49].id));
        frame(&ctx, &mut state, 1.4, &[Key::PageDown]);
        assert_eq!(state.selected_agent_id.as_ref(), Some(&all[0].id));
        assert_eq!(adjacent_bank(&all[..23], 10, 1).id, all[20].id);
        assert_eq!(adjacent_bank(&all[..23], 20, 1).id, all[0].id);
    }

    #[test]
    fn potato_is_saved_and_skips_the_shader_in_both_layouts() {
        let ctx = egui::Context::default();
        set_target_format(&ctx, eframe::wgpu::TextureFormat::Rgba8Unorm);
        let (mut state, _sent) = window();
        remember(TASTE, json!({"mood":"Ember","layout":"Record","muted":true,"volume":6,"hands_free":false}));
        state.enter_vibe_mode(&ctx);
        assert_eq!(state.vibe.band.mood(), Mood::Ember);
        let shader = |shapes: Vec<ClippedShape>| shapes.iter().any(|s| matches!(s.shape, Shape::Callback(_)));
        assert!(shader(frame(&ctx, &mut state, 1.0, &[])));
        assert!(!shader(frame(&ctx, &mut state, 1.1, &[Key::P])));
        assert!(state.vibe.potato);
        state.exit_vibe_mode(&ctx);
        state.enter_vibe_mode(&ctx);
        assert!(state.vibe.potato);
        assert!(!shader(frame(&ctx, &mut state, 1.2, &[Key::T])));
        assert_eq!(state.vibe.layout, VibeLayout::Stream);
        frame(&ctx, &mut state, 1.3, &[Key::Slash]);
        frame(&ctx, &mut state, 1.4, &[Key::P]);
        assert!(state.vibe.typing && state.vibe.potato);
        frame(&ctx, &mut state, 1.5, &[Key::Escape]);
        assert!(!shader(frame(&ctx, &mut state, 1.6, &[Key::T])));
        assert!(shader(frame(&ctx, &mut state, 1.7, &[Key::P])));
    }

    #[test]
    fn the_front_panel_follows_a_change_of_theme() {
        use crate::theme::ThemeKind;
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        frame(&ctx, &mut state, 1.0, &[Key::P]);
        for (theme, dark) in [(ThemeKind::Light, false), (ThemeKind::PaseoDark, true), (ThemeKind::AntigravityLight, false)] {
            state.palette = Palette::for_theme_resolved(theme, dark);
            frame(&ctx, &mut state, 1.1, &[]);
            assert_eq!(state.vibe.panel.as_ref().unwrap().is_dark(), dark);
        }
    }

    #[test]
    fn front_panel_switches_change_the_view_and_selected_agent() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        state.vibe.band.seat("a", AgentStatus::Running);
        frame(&ctx, &mut state, 4.9, &[]);
        let switch = ctx.read_response(Id::unique("vibe_potato")).unwrap().rect.right_center() - Vec2::new(20.0, 0.0);
        click(&ctx, &mut state, switch);
        assert!(state.vibe.potato);
        frame(&ctx, &mut state, 5.0, &[]);
        let dump = ctx.read_response(Id::unique("vibe_dump")).unwrap().rect;
        click(&ctx, &mut state, dump.center());
        assert_eq!(state.vibe.held_dump.as_ref().unwrap().0.id, "a");
        click(&ctx, &mut state, dump.center());
        assert!(state.vibe.held_dump.is_none());
        click(&ctx, &mut state, dump.center());
        let row = ctx.read_response(Id::unique(("vibe_channel", "b"))).unwrap().rect;
        click(&ctx, &mut state, row.left_center() + Vec2::new(32.0, 0.0));
        assert_eq!(state.selected_agent_id.as_deref(), Some("b"));
        frame(&ctx, &mut state, 5.0, &[]);
        assert!(state.vibe.held_dump.is_none());
        let paddle = ctx.read_response(Id::unique(("vibe_paddle", "a"))).unwrap().rect;
        click(&ctx, &mut state, paddle.center_bottom() - Vec2::new(0.0, 30.0));
        assert_eq!(state.selected_agent_id.as_deref(), Some("a"));
    }

    #[test]
    fn the_sound_shortcut_cycles_through_the_menu_in_order() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        state.vibe.band.set_style(SoundStyle::Orbit);
        for (i, style) in SoundStyle::ALL.into_iter().cycle().skip(1).take(SoundStyle::ALL.len()).enumerate() {
            frame(&ctx, &mut state, 1.0 + i as f64, &[Key::S]);
            assert_eq!(state.vibe.band.style(), style);
        }
    }

    #[test]
    fn sound_styles_persist_and_shortcuts_respect_the_menu_and_typing() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        for (i, style) in [SoundStyle::Focus, SoundStyle::Drive, SoundStyle::Reggae].into_iter().enumerate() {
            frame(&ctx, &mut state, 1.0 + i as f64, &[Key::S]);
            assert_eq!(state.vibe.band.style(), style);
        }
        state.exit_vibe_mode(&ctx);
        state.enter_vibe_mode(&ctx);
        frame(&ctx, &mut state, 4.9, &[]);
        assert_eq!(state.vibe.band.style(), SoundStyle::Reggae);
        let button = ctx.read_response(Id::unique("vibe_style_button")).unwrap().rect;
        click(&ctx, &mut state, button.center());
        let menu = Id::unique("vibe_styles");
        assert!(egui::Popup::is_id_open(&ctx, menu));
        frame(&ctx, &mut state, 5.1, &[Key::Escape]);
        assert!(state.vibe.active && !egui::Popup::is_id_open(&ctx, menu));
        frame(&ctx, &mut state, 5.2, &[Key::Slash]);
        frame(&ctx, &mut state, 5.3, &[Key::S]);
        assert!(state.vibe.typing);
        assert_eq!(state.vibe.band.style(), SoundStyle::Reggae);
    }

    #[test]
    fn both_layouts_draw_every_kind_of_note() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        let band = Arc::clone(&state.vibe.band);
        for (i, kind) in ["read", "edit", "shell"].into_iter().enumerate() {
            let call = json!({"type": "tool_call", "callId": i.to_string(), "status": "failed", "detail": {"type": kind}});
            band.hear("b", &serde_json::from_value(call).unwrap());
        }
        band.set_status("b", AgentStatus::NeedsInput);
        band.set_status("b", AgentStatus::Idle);
        assert_eq!(grooves(&state).len(), 2, "the chosen agent and the working one");
        for (time, key) in [(1.0, Key::V), (1.1, Key::T), (1.2, Key::V), (1.3, Key::Slash)] {
            frame(&ctx, &mut state, time, &[key]);
        }
        assert_eq!(state.vibe.layout, VibeLayout::Stream);
        assert_eq!(band.mood(), Mood::Mono);
        assert!(state.vibe.typing);
        frame(&ctx, &mut state, 1.4, &[Key::Escape]);
        assert!(state.vibe.active, "the first Esc closes the text field");
        frame(&ctx, &mut state, 1.5, &[Key::Escape]);
        assert!(!state.vibe.active);
    }

    #[test]
    fn a_key_does_not_answer_a_request_that_just_appeared() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        assert!(!state.yolo_mode);
        let request = json!({"id": "r", "provider": "claude", "name": "Bash", "kind": "tool"});
        set_agent(&mut state, json!({"id": "a", "status": "running", "pendingPermissions": [request]}));
        assert!(waiting_request(&state).is_some());
        frame(&ctx, &mut state, 1.0, &[Key::Enter]);
        frame(&ctx, &mut state, 1.2, &[Key::Enter]);
        assert!(waiting_request(&state).is_some());
        frame(&ctx, &mut state, 1.8, &[Key::Enter]);
        assert!(waiting_request(&state).is_none());
    }

    #[test]
    fn j_goes_to_the_agent_that_asks_something_yolo_mode_cannot_answer() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        let ask = |state: &mut AppState, request: serde_json::Value| {
            set_agent(state, json!({"id": "b", "status": "running", "pendingPermissions": [request]}));
            state.vibe.band.set_status("b", AgentStatus::NeedsInput);
        };
        ask(&mut state, json!({"id": "r", "provider": "claude", "name": "Bash", "kind": "tool"}));
        assert!(asking(&state).is_some(), "without YOLO, tool requests wait for the user");
        state.enable_yolo_mode();
        ask(&mut state, json!({"id": "r", "provider": "claude", "name": "Bash", "kind": "tool"}));
        assert_eq!(asking(&state), None);
        let input = json!({"questions": [{"question": "Which?", "header": "H", "options": [], "multiSelect": false}]});
        ask(&mut state, json!({"id": "q", "provider": "claude", "name": "Ask", "kind": "question", "input": input}));
        frame(&ctx, &mut state, 1.0, &[Key::J]);
        assert_eq!(state.selected_agent_id.as_deref(), Some("b"));
        assert_eq!(asking(&state), None, "its card shows instead");
        frame(&ctx, &mut state, 1.1, &[]);
        frame(&ctx, &mut state, 1.8, &[Key::Enter]);
        assert_eq!(state.vibe.layout, VibeLayout::Stream);
    }

    #[test]
    fn esc_cancels_what_is_being_transcribed_before_it_leaves() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        state.dictation.phase = DictationPhase::Transcribing;
        frame(&ctx, &mut state, 1.0, &[Key::Escape]);
        assert!(state.vibe.active && !state.dictation.is_transcribing());
        frame(&ctx, &mut state, 1.1, &[Key::Escape]);
        assert!(!state.vibe.active);
    }

    /// Vibe Mode with an open microphone that has no recorder behind it.
    fn open_microphone(ctx: &egui::Context) -> (AppState, Sent) {
        let (mut state, sent) = window();
        state.config.animate_interface = true;
        state.connection = ConnectionState::Connected(Default::default());
        state.enter_vibe_mode(ctx);
        state.vibe.entered = -20.0;
        state.dictation.phase = DictationPhase::Listening;
        (state, sent)
    }

    fn space(ctx: &egui::Context, state: &mut AppState, time: f64, pressed: bool) -> Vec<ClippedShape> {
        let modifiers = Modifiers::NONE;
        draw(ctx, state, time, vec![egui::Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers }])
    }

    /// Lets the microphone hear a word, and the daemon the text so far.
    fn speak(state: &mut AppState, text: &str) {
        let pcm: Vec<u8> = (0..2560i32).flat_map(|i| (((i % 40) * 400) as i16).to_le_bytes()).collect();
        for part in pcm.chunks(1280) {
            let _ = state.dictation.ingest_frame(crate::dictation::analyze_pcm16_frame(part), true);
        }
        state.dictation.partial_text = text.to_owned();
    }

    #[test]
    fn a_held_space_sends_when_it_is_let_go_and_a_tap_keeps_the_microphone_open() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = open_microphone(&ctx);
        space(&ctx, &mut state, 1.0, true);
        assert!(state.dictation.is_recording());
        for i in 1..5 {
            space(&ctx, &mut state, 1.0 + 0.2 * f64::from(i), true);
            assert!(state.dictation.is_recording(), "a held key repeats");
        }
        speak(&mut state, "fix it");
        space(&ctx, &mut state, 2.0, false);
        assert!(state.dictation.is_recording(), "the last sound still comes in");
        frame(&ctx, &mut state, 2.0 + TAIL + 0.01, &[]);
        assert!(state.dictation.is_transcribing());

        let (mut state, _sent) = open_microphone(&ctx);
        space(&ctx, &mut state, 3.0, true);
        space(&ctx, &mut state, 3.1, false);
        frame(&ctx, &mut state, 5.0, &[]);
        assert!(state.dictation.is_recording(), "that was a tap");
        speak(&mut state, "fix it");
        space(&ctx, &mut state, 5.1, true);
        assert!(state.dictation.is_transcribing());
        space(&ctx, &mut state, 5.2, false);
    }

    #[test]
    fn spoken_words_stand_large_then_fly_to_the_label_and_light_it_up_when_sent() {
        for layout in [VibeLayout::Record, VibeLayout::Stream] {
            let ctx = egui::Context::default();
            let (mut state, _sent) = open_microphone(&ctx);
            state.vibe.layout = layout;
            space(&ctx, &mut state, 1.0, true);
            speak(&mut state, "fix the build");
            let word = |shapes: &[ClippedShape]| {
                shapes.iter().find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == "build" => {
                        let rect = shape.shape.visual_bounding_rect();
                        assert!(shape.clip_rect.intersects(rect));
                        Some((rect.center(), text.galley.size().y))
                    }
                    _ => None,
                })
            };
            let mut shapes = Vec::new();
            for i in 1..30 {
                shapes = frame(&ctx, &mut state, 1.0 + f64::from(i) / 60.0, &[]);
            }
            let (stood, height) = word(&shapes).expect("the words are on screen");
            assert!(height > 24.0, "{height}");
            space(&ctx, &mut state, 1.6, false);
            let shapes = frame(&ctx, &mut state, 2.1, &[]);
            let (flew, _) = word(&shapes).expect("the word is on its way");
            let middle = ctx.read_response(Id::unique("vibe_label")).unwrap().rect.center();
            assert!((flew - middle).length() < (stood - middle).length() - 5.0);
            for i in 0..60 {
                frame(&ctx, &mut state, 2.2 + f64::from(i) / 60.0, &[]);
            }
            assert!(state.vibe.speech.heat < 0.7, "nothing went out yet");
            handle_final_transcript(&ctx, &mut state, "Fix the build.".to_owned(), 3.2);
            state.dictation.phase = DictationPhase::Muted;
            frame(&ctx, &mut state, 3.21, &[]);
            assert!(state.vibe.speech.heat > 0.8);
            for i in 0..200 {
                frame(&ctx, &mut state, 3.3 + f64::from(i) / 60.0, &[]);
            }
            assert!(!state.vibe.speech.moves(), "the light goes out again");
        }
    }

    #[test]
    fn the_record_rests_when_nobody_works_and_moves_in_steps_without_motion() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        motion::tick(0.0, false);
        assert!(!goes_on(&state, false));
        motion::tick(0.0, true);
        assert!(goes_on(&state, false), "agent b works");
        state.vibe.band.set_status("b", AgentStatus::Idle);
        turn(&mut state.vibe);
        assert!(goes_on(&state, false), "its last notes still pass");
        state.vibe.band.leave("b");
        // The mark goes on to the top first.
        state.vibe.turned = 0.0;
        turn(&mut state.vibe);
        assert!(!state.vibe.is_resting);
        state.vibe.turned = 1.0;
        turn(&mut state.vibe);
        assert!(state.vibe.is_resting && state.vibe.turned == 0.0);
        assert!(!goes_on(&state, false));
        assert!(goes_on(&state, true), "the controls move");
        state.vibe.band.seat("b", AgentStatus::Running);
        turn(&mut state.vibe);
        assert!(!state.vibe.is_resting);
    }

    #[test]
    fn captions_are_plain_and_short() {
        assert_eq!(plain("## Done\nThe **fix** is in [`a.rs`](x/a.rs), see `b` [1] C#"), "Done The fix is in a.rs, see b [1] C#");
        assert_eq!(tail("one two three", 8), "three");
        assert_eq!(head("one two three", 4), "one…");
        assert_eq!(summary(Tally { edits: 2, runs: 1, ..Tally::default() }), "2 edits, 1 command");
    }

    #[test]
    fn dictated_text_goes_into_the_message_box_with_a_space() {
        let (mut state, _sent) = window();
        state.active_view = ActiveView::Conversation;
        state.insert_dictated_text("fix the build");
        state.insert_dictated_text("and run tests");
        assert_eq!(state.composer_text, "fix the build and run tests");
        assert!(state.focus_composer && state.cursor_to_end);
        state.active_view = ActiveView::NewWorkspace;
        state.insert_dictated_text("start here");
        assert_eq!(state.new_workspace.prompt, "start here");
    }

    #[test]
    fn without_a_player_the_intro_says_nothing_about_the_sound() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.connection = ConnectionState::Connected(Default::default());
        state.enter_vibe_mode(&ctx);
        state.vibe.entered = 4.0;
        let says = |state: &mut AppState, start: &str| {
            frame(&ctx, state, 5.0, &[])
                .iter()
                .any(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text().starts_with(start)))
        };
        assert!(says(&mut state, "Your agents are playing"));
        state.vibe.player = Some(Player::broken());
        assert!(says(&mut state, NO_PLAYER));
        assert!(!says(&mut state, "Your agents are playing"));
    }

    #[test]
    fn vibe_mode_exposes_yolo_warning_and_immediate_off_switch_when_faded() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let (mut state, _sent) = window();
        state.enter_vibe_mode(&ctx);
        state.vibe.entered = -10.0;
        state.vibe.pointer_moved = -10.0;
        state.vibe.hud_alpha = HUD_FADED;

        let find_yolo_pill = |shapes: &[ClippedShape]| {
            shapes.iter().find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == "YOLO" => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            })
        };
        assert!(find_yolo_pill(&frame(&ctx, &mut state, 4.0, &[])).is_none());

        state.enable_yolo_mode();
        let shapes = frame(&ctx, &mut state, 5.0, &[]);
        let yolo_pos =
            find_yolo_pill(&shapes).expect("active YOLO warning pill must stay visible when Vibe HUD fades");

        // Clicking the pill disables YOLO mode immediately without opening the warning modal.
        click(&ctx, &mut state, yolo_pos);
        assert!(!state.yolo_mode);
        assert!(!state.yolo_confirm_open);

        // Escape closes an open YOLO confirmation modal without exiting Vibe Mode.
        state.yolo_confirm_open = true;
        frame(&ctx, &mut state, 5.0, &[Key::Escape]);
        assert!(!state.yolo_confirm_open);
        assert!(state.vibe.active);
    }

    #[test]
    fn idle_selection_does_not_strand_busy_banks_and_recent_agents_come_first() {
        let ctx = egui::Context::default();
        let (mut state, mut sent) = window();
        state.agents.clear();
        set_agent(&mut state, json!({"id": "idle", "title": "Idle", "status": "idle", "updatedAt": "2026-12-28T16:20:00Z"}));
        let ask = json!({"id": "p1", "provider": "claude", "name": "Ask", "kind": "question"});
        set_agent(&mut state, json!({
            "id": "asking",
            "title": "Asking",
            "status": "idle",
            "updatedAt": "2026-12-28T15:00:00Z",
            "pendingPermissions": [ask],
        }));
        for n in 0..19 {
            set_agent(&mut state, json!({
                "id": format!("r{n:02}"),
                "title": format!("Run {n}"),
                "status": "running",
                "updatedAt": format!("2026-12-28T16:{n:02}:00Z"),
            }));
        }
        state.open_tabs = vec!["idle".into()];
        state.selected_agent_id = Some("idle".into());

        state.enter_vibe_mode(&ctx);
        let all = grooves(&state);
        assert_eq!(all.len(), 20, "idle selected agent must not create a 21st single-groove tail bank");
        assert_eq!(bank_start(&all, state.selected_agent_id.as_deref()), 0);
        assert_eq!(all[0].id, "asking", "agents waiting on input come first");
        assert_eq!(all[1].id, "r18", "most recently updated running agents fill the first bank");
        assert_eq!(all[2].id, "r17");

        frame(&ctx, &mut state, 1.0, &[]);
        let subs = subscribed(&mut sent).expect("vibe mode should subscribe to active agents");
        assert!(subs.contains(&"asking".to_owned()));
        assert!(subs.contains(&"r18".to_owned()));
    }

    fn connected_vibe_with_manager() -> (
        egui::Context,
        AppState,
        Sent,
        crossbeam_channel::Sender<crate::client::DaemonEvent>,
    ) {
        let ctx = egui::Context::default();
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (ev_tx, event_rx) = crossbeam_channel::unbounded();
        let client = DaemonClientHandle { cmd_tx, event_rx };
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let mut state = AppState::new(
            url,
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(client),
            crate::config::AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(Default::default());
        for (id, status) in [("a", "idle"), ("b", "running")] {
            set_agent(&mut state, json!({"id": id, "title": format!("Agent {id}"), "status": status}));
        }
        state.open_tabs = vec!["a".to_owned()];
        state.selected_agent_id = Some("a".to_owned());
        state.plugins.push(crate::plugins::PluginListItem {
            id: crate::manager::PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.manager.agent_id = Some("mgr-1".into());
        state.enter_vibe_mode(&ctx);
        state.vibe.entered = -20.0;
        (ctx, state, sent, ev_tx)
    }

    fn ctrl_space(ctx: &egui::Context, state: &mut AppState, time: f64, pressed: bool) -> Vec<ClippedShape> {
        let mut events = vec![egui::Event::Key {
            key: Key::Space,
            physical_key: Some(Key::Space),
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL,
        }];
        if pressed {
            events.push(egui::Event::Text(" ".into()));
        }
        draw(ctx, state, time, events)
    }

    #[test]
    fn ctrl_space_in_vibe_mode_opens_manager_dictation_polls_and_sends_respecting_review() {
        use crate::client::DaemonEvent;

        for review in [false, true] {
            let (ctx, mut state, mut sent, ev_tx) = connected_vibe_with_manager();
            state.config.review_manager_dictation_before_send = review;

            // Pressing Ctrl+Space opens Manager dictation and starts recording without leaving Vibe Mode.
            ctrl_space(&ctx, &mut state, 1.0, true);
            assert!(state.vibe.active);
            assert!(state.manager.dictation.open);
            assert!(state.dictation.is_recording());
            assert!(matches!(state.space_hold, Some(crate::ui::SpaceHold::ManagerHeld { .. })));
            let active_ctx = state
                .manager
                .dictation
                .context
                .items()
                .find(|(kind, _, _)| *kind == crate::manager::Attachment::Active)
                .expect("Manager dictation captures active UI context")
                .2;
            assert_eq!(active_ctx["activeView"], "vibe");

            // Holding Ctrl+Space keeps recording and emitting audio without sending yet.
            let id = state.dictation.stream_id().unwrap().to_owned();
            let _ = state.dictation.on_ack(&id, -1);
            let speech = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
            let actions = state.dictation.ingest_frame(speech, true);
            state.apply_dictation_actions(&ctx, actions);
            let mut saw_start = false;
            while let Ok(cmd) = sent.try_recv() {
                if matches!(cmd, UiCommand::DictationStreamStart { .. }) {
                    saw_start = true;
                }
                assert!(!matches!(cmd, UiCommand::SendMessage { .. }));
            }
            assert!(saw_start, "Ctrl+Space should start a dictation stream");

            // Also verify `poll_dictation` runs while `state.vibe.active == true` even on idle frames:
            // trigger a partial transcript and check Vibe's flying speech overlay ignores it.
            state.dictation.partial_text = "status check".into();
            let shapes = frame(&ctx, &mut state, 1.1, &[]);
            assert!(state.vibe.active && state.manager.dictation.open);
            assert!(!state.vibe.speech.has_words(), "Vibe speech overlay must not steal Manager dictation words");
            assert!(
                shapes.iter().all(|c| !matches!(&c.shape, Shape::Text(t) if t.galley.text() == "Let go of Space to send, Esc cancels")),
                "Vibe dictation hint must not appear behind Manager dictation modal"
            );

            // Releasing after hold threshold finishes recording and respects `review_manager_dictation_before_send`.
            ctrl_space(&ctx, &mut state, 1.35, false);
            assert!(state.vibe.active);
            assert!(state.dictation.is_transcribing());
            assert_eq!(state.manager.dictation.auto_send_on_final, !review);

            // Deliver final transcript from daemon and confirm it routes to Manager, never to Vibe's selected agent.
            ev_tx.send(DaemonEvent::DictationFinal {
                dictation_id: id,
                text: "check build status".into(),
            }).unwrap();
            frame(&ctx, &mut state, 1.5, &[]);
            assert!(state.vibe.active, "completing Manager dictation must keep Vibe Mode active");
            assert!(state.vibe.sent_echo.is_none(), "Vibe sent echo must not show Manager dictation");

            let messages: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
                .filter_map(|cmd| match cmd {
                    UiCommand::SendMessage { agent_id, text, .. } => Some((agent_id, text)),
                    _ => None,
                })
                .collect();
            if review {
                assert!(state.manager.dictation.open);
                assert_eq!(state.manager.dictation.text, "check build status");
                assert!(messages.is_empty(), "review mode must not auto-send: {messages:?}");
                assert!(state.submit_manager_dictation(&ctx));
                let sent_after: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
                    .filter_map(|cmd| match cmd {
                        UiCommand::SendMessage { agent_id, text, .. } => Some((agent_id, text)),
                        _ => None,
                    })
                    .collect();
                assert!(!state.manager.dictation.open);
                assert_eq!(sent_after.len(), 1);
                assert_eq!(sent_after[0].0, "mgr-1");
                assert!(sent_after[0].1.starts_with("check build status\n\n<hexu-ui-context>"));
            } else {
                assert!(!state.manager.dictation.open);
                assert_eq!(messages.len(), 1, "expected one Manager SendMessage, got {messages:?}");
                assert_eq!(messages[0].0, "mgr-1");
                assert!(messages[0].1.starts_with("check build status\n\n<hexu-ui-context>"));
            }
        }
    }

    #[test]
    fn poll_dictation_runs_in_vibe_mode_and_handles_errors_for_manager_modal() {
        let (ctx, mut state, mut sent, _ev_tx) = connected_vibe_with_manager();
        ctrl_space(&ctx, &mut state, 1.0, true);
        assert!(state.vibe.active && state.manager.dictation.open && state.dictation.is_recording());
        let id = state.dictation.stream_id().unwrap().to_owned();
        let _ = state.dictation.on_ack(&id, -1);

        // Drive an audio error into the live dictation phase and confirm `poll_dictation` runs
        // in Vibe Mode's `app_frame` branch to clear auto-send and reset the phase.
        state.manager.dictation.auto_send_on_final = true;
        state.dictation.phase = DictationPhase::Error("mic gone".into());
        frame(&ctx, &mut state, 1.1, &[]);
        assert!(state.vibe.active);
        assert!(!state.manager.dictation.auto_send_on_final);
        assert_eq!(state.dictation.phase, DictationPhase::Muted);
        assert!(std::iter::from_fn(|| sent.try_recv().ok()).all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));
    }

    #[test]
    fn ctrl_space_in_vibe_mode_works_when_hands_free_is_listening() {
        let (ctx, mut state, _sent, _ev_tx) = connected_vibe_with_manager();
        state.dictation.listen_mode = ListenMode::HandsFree;
        state.dictation.start_mic(Some(ctx.clone()));
        assert_eq!(state.dictation.phase, DictationPhase::Listening);

        ctrl_space(&ctx, &mut state, 1.0, true);
        assert!(state.vibe.active);
        assert!(state.manager.dictation.open);
        assert!(state.dictation.is_recording());
        assert!(state.dictation.stream_id().is_some());
    }

    #[test]
    fn esc_cancels_manager_dictation_in_vibe_mode_without_exiting_vibe_mode() {
        let (ctx, mut state, mut sent, _ev_tx) = connected_vibe_with_manager();

        // 1. Esc while holding Ctrl+Space and recording cancels dictation and keeps Vibe Mode active.
        ctrl_space(&ctx, &mut state, 1.0, true);
        assert!(state.vibe.active && state.manager.dictation.open && state.dictation.is_recording());
        draw(
            &ctx,
            &mut state,
            1.1,
            vec![
                egui::Event::Key {
                    key: Key::Space,
                    physical_key: Some(Key::Space),
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert!(state.vibe.active, "Esc must cancel Manager dictation without exiting Vibe Mode");
        assert!(!state.manager.dictation.open);
        assert!(!state.dictation.is_active());
        assert!(state.space_hold.is_none());
        assert!(std::iter::from_fn(|| sent.try_recv().ok()).all(|cmd| !matches!(cmd, UiCommand::SendMessage { .. })));

        // 2. A second Esc after Manager dictation is closed exits Vibe Mode normally.
        frame(&ctx, &mut state, 1.2, &[Key::Escape]);
        assert!(!state.vibe.active);
    }

    #[test]
    fn vibe_shortcuts_yield_while_manager_dictation_is_open_and_bare_space_still_works() {
        let (ctx, mut state, _sent, _ev_tx) = connected_vibe_with_manager();
        state.vibe.band.set_mood(Mood::Aurora);
        state.vibe.band.set_style(SoundStyle::Orbit);
        state.vibe.band.set_volume(5);
        state.vibe.layout = VibeLayout::Record;
        state.vibe.potato = false;
        let sound_before = state.vibe.is_sound_on();

        // Add a pending request to confirm Y/N/Enter do not answer it behind Manager dictation.
        let request = json!({"id": "r1", "provider": "claude", "name": "Bash", "kind": "tool"});
        set_agent(&mut state, json!({"id": "a", "status": "running", "pendingPermissions": [request]}));
        frame(&ctx, &mut state, 1.0, &[]);

        ctrl_space(&ctx, &mut state, 1.6, true);
        ctrl_space(&ctx, &mut state, 1.65, false);
        assert!(state.vibe.active && state.manager.dictation.open && state.dictation.is_recording());

        // None of Vibe Mode's single-key or navigation shortcuts should fire while Manager dictation is open.
        for (i, key) in [
            Key::M,
            Key::P,
            Key::T,
            Key::V,
            Key::S,
            Key::H,
            Key::J,
            Key::OpenBracket,
            Key::CloseBracket,
            Key::Minus,
            Key::Slash,
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Y,
            Key::N,
            Key::Space,
        ]
        .into_iter()
        .enumerate()
        {
            let t = 1.7 + f64::from(i as u32) * 0.05;
            frame(&ctx, &mut state, t, &[key]);
            draw(
                &ctx,
                &mut state,
                t + 0.01,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        assert!(state.vibe.active);
        assert!(state.manager.dictation.open);
        assert!(state.dictation.is_recording(), "bare Space while Manager dictation is open must not trigger Vibe talk");
        assert!(state.vibe.held.is_none());
        // Enter goes to Manager dictation, not to Vibe's permission request behind the modal.
        frame(&ctx, &mut state, 2.8, &[Key::Enter]);
        assert!(state.vibe.active);
        assert_eq!(state.vibe.is_sound_on(), sound_before);
        assert!(!state.vibe.potato);
        assert_eq!(state.vibe.layout, VibeLayout::Record);
        assert_eq!(state.vibe.band.mood(), Mood::Aurora);
        assert_eq!(state.vibe.band.style(), SoundStyle::Orbit);
        assert_eq!(state.vibe.band.volume(), 5);
        assert_eq!(state.selected_agent_id.as_deref(), Some("a"));
        assert!(!state.vibe.typing);
        assert!(waiting_request(&state).is_some(), "Y/N/Enter must not answer Vibe permission request");

        // Close Manager dictation with Esc, then verify bare Space still starts Vibe dictation.
        frame(&ctx, &mut state, 3.0, &[Key::Escape]);
        assert!(state.vibe.active && !state.manager.dictation.open && !state.dictation.is_active());
        space(&ctx, &mut state, 3.1, true);
        assert!(state.vibe.active && !state.manager.dictation.open);
        assert!(state.dictation.is_recording(), "bare Space must still start Vibe dictation when Manager modal is closed");
        assert!(state.vibe.held.is_some());
    }

    #[test]
    fn last_words_cache_hits_invalidates_and_handles_large_streaming_messages() {
        let (mut state, _sent) = window();
        let mut tl = crate::state::AgentTimeline::new("a");
        let long_prefix = "Intro paragraph with plenty of filler text. ".repeat(200);
        let msg = format!("{long_prefix}\n\nFinal **streaming** paragraph with `code`.");
        tl.push_item(
            crate::protocol::TimelineItem::AssistantMessage { text: msg, message_id: None },
            "2026-12-28T16:00:00Z",
            Some(1),
        );
        state.timelines.insert("a".into(), tl);

        // First call computes and populates the single-slot cache.
        let first = cached_last_words(&mut state, "a", true).unwrap();
        assert_eq!(first, "Final streaming paragraph with code.");
        assert_eq!(state.vibe.last_words.as_ref().unwrap().hits, 0);

        // Second call with identical inputs hits cache.
        let second = cached_last_words(&mut state, "a", true).unwrap();
        assert_eq!(second, first);
        assert_eq!(state.vibe.last_words.as_ref().unwrap().hits, 1);

        // Switching `is_running` invalidates and returns the head of the first paragraph.
        let finished = cached_last_words(&mut state, "a", false).unwrap();
        assert!(finished.starts_with("Intro paragraph with plenty of filler text."));
        assert_eq!(state.vibe.last_words.as_ref().unwrap().hits, 0);
        assert_eq!(cached_last_words(&mut state, "a", false).unwrap(), finished);
        assert_eq!(state.vibe.last_words.as_ref().unwrap().hits, 1);

        // Streaming append invalidates cleanly.
        state.timelines.get_mut("a").unwrap().push_item(
            crate::protocol::TimelineItem::AssistantMessage {
                text: "Brand new conclusion.".into(),
                message_id: None,
            },
            "2026-12-28T16:01:00Z",
            Some(2),
        );
        let updated = cached_last_words(&mut state, "a", true).unwrap();
        assert_eq!(updated, "Brand new conclusion.");
        assert_eq!(state.vibe.last_words.as_ref().unwrap().hits, 0);
    }

    #[test]
    fn front_panel_uses_hexu_branding_and_keeps_hud_visible_under_focus() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.enter_vibe_mode(&ctx);
        let shapes = frame(&ctx, &mut state, 1.0, &[Key::P]);
        let letters: Vec<&str> = shapes
            .iter()
            .filter_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text().len() == 1 => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        for ch in ["h", "e", "x", "u"] {
            assert!(letters.contains(&ch), "expected '{ch}' in front panel brand badge, got {letters:?}");
        }
        assert!(!letters.contains(&"p"), "front panel brand must not render 'paseo'");

        // Focusing any HUD control (e.g. sound button) keeps the HUD visible even when pointer is idle.
        state.vibe.pointer_moved = -10.0;
        let sound_id = Id::unique("vibe_hud").with("sound");
        ctx.memory_mut(|m| m.request_focus(sound_id));
        frame(&ctx, &mut state, 20.0, &[]);
        assert!(state.vibe.hud_alpha > 0.9, "HUD must stay visible while a HUD control has keyboard focus");
    }

    #[test]
    fn colors_maintain_wcag_contrast_across_moods_and_themes() {
        use crate::theme::{ThemeKind, contrast};
        for theme in [
            ThemeKind::Light,
            ThemeKind::PaseoDark,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::EInk,
        ] {
            let p = Palette::for_theme(theme);
            let min = p.least_contrast();
            for mood in Mood::ALL {
                let c = Colors::new(mood, &p);
                assert!(
                    contrast(c.text, c.bg) >= min,
                    "text contrast failed for {theme:?}/{mood:?}: {}",
                    contrast(c.text, c.bg)
                );
                assert!(
                    contrast(c.muted, c.bg) >= min,
                    "muted contrast failed for {theme:?}/{mood:?}: {}",
                    contrast(c.muted, c.bg)
                );
                assert!(
                    contrast(c.accent, c.bg) >= min,
                    "accent contrast failed for {theme:?}/{mood:?}: {}",
                    contrast(c.accent, c.bg)
                );
                if p.high_contrast || p.eink {
                    assert_eq!(c.bg, p.surface0, "{theme:?} should keep surface0 background");
                }
            }
        }
    }

    #[test]
    fn narrow_hud_with_yolo_avoids_horizontal_overlap() {
        for width in [760.0, 640.0] {
            let ctx = egui::Context::default();
            let (mut state, _sent) = window();
            state.config.animate_interface = false;
            state.enable_yolo_mode();
            state.enter_vibe_mode(&ctx);
            state.vibe.band.set_style(SoundStyle::Chiptune);
            choose_random_style(&mut state, 1.0);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                time: Some(1.0),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut state));
            out.textures_delta.clear();
            let potato = ctx.read_response(Id::unique("vibe_potato")).unwrap().rect;
            let yolo = ctx.read_response(Id::unique("vibe_hud").with("yolo_badge")).unwrap().rect;
            let style = ctx.read_response(Id::unique("vibe_style_button")).unwrap().rect;
            assert!(potato.right() <= yolo.left() + 0.5, "width {width}: potato {potato:?} overlaps yolo {yolo:?}");
            assert!(yolo.right() <= style.left() + 0.5, "width {width}: yolo {yolo:?} overlaps style {style:?}");
        }
    }

    #[test]
    fn vinyl_palette_maintains_contrast_on_dark_vinyl_across_light_and_eink_themes() {
        use crate::theme::{ThemeKind, contrast};
        for theme in [
            ThemeKind::Light,
            ThemeKind::PaseoDark,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::EInk,
        ] {
            let p = Palette::for_theme(theme);
            let vp = vinyl_palette(&p);
            let min = p.least_contrast();
            assert!(
                contrast(VINYL_BG.blend(vp.border_focus), VINYL_BG) >= 3.0,
                "vinyl focus ring low contrast for {theme:?}"
            );
            for (name, dot) in [
                ("running", vp.dot_running),
                ("warning", vp.dot_warning),
                ("danger", vp.dot_danger),
                ("success", vp.dot_success),
                ("idle", vp.dot_idle),
            ] {
                assert!(
                    contrast(dot, VINYL_BG) >= min,
                    "vinyl dot {name} contrast failed for {theme:?}: {}",
                    contrast(dot, VINYL_BG)
                );
            }
        }
    }

    #[test]
    fn stream_speech_clip_rect_allows_two_lines_without_chopping_top() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = open_microphone(&ctx);
        state.vibe.layout = VibeLayout::Stream;
        space(&ctx, &mut state, 1.0, true);
        speak(
            &mut state,
            "first line of a longer dictated message that wraps onto two lines cleanly in stream layout",
        );
        let mut shapes = Vec::new();
        for i in 1..20 {
            shapes = frame(&ctx, &mut state, 1.0 + f64::from(i) / 60.0, &[]);
        }
        let first_word = shapes.iter().find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == "first" => Some((t.pos.y, c.clip_rect.top())),
            _ => None,
        });
        let (top_y, clip_top) = first_word.expect("first line of two-line stream speech must render");
        assert!(top_y >= clip_top - 1.0, "top line at y={top_y} was clipped by clip_top={clip_top}");
    }

    #[test]
    fn front_panel_focus_ring_renders_above_selected_row_fill() {
        let ctx = egui::Context::default();
        let (mut state, _sent) = window();
        state.config.animate_interface = false;
        state.palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        state.enter_vibe_mode(&ctx);
        frame(&ctx, &mut state, 1.0, &[Key::P]);
        let row_id = Id::unique(("vibe_channel", "a"));
        ctx.memory_mut(|m| m.request_focus(row_id));
        let shapes = frame(&ctx, &mut state, 1.1, &[]);
        let row_rect = ctx.read_response(row_id).unwrap().rect;
        let fill_idx = shapes.iter().position(|c| match &c.shape {
            Shape::Rect(r) => (r.rect.min - row_rect.min).length() < 1.0 && r.fill != Color32::TRANSPARENT,
            _ => false,
        });
        let stroke_idx = shapes.iter().rposition(|c| match &c.shape {
            Shape::Rect(r) => (r.rect.min - row_rect.min).length() < 1.0 && r.stroke.width > 0.0,
            _ => false,
        });
        let (fill_idx, stroke_idx) = (fill_idx.expect("row fill"), stroke_idx.expect("focus ring stroke"));
        assert!(stroke_idx > fill_idx, "focus ring ({stroke_idx}) must paint after row fill ({fill_idx})");
    }
}
