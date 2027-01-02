//! The music of Vibe Mode: what the agents do, as notes.
//!
//! The connection thread tells the [`Band`] what it receives, the sound thread plays that and the
//! window draws it. So the music goes on while the window is hidden and nothing paints it.

use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::protocol::{AgentStatus, TimelineItem};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use crate::time::Instant;

/// Seconds the record takes for one turn, and so how long a note stays on it.
pub const TURN: f64 = 32.0;
/// Lookahead so the audio thread never passes a note before it is scheduled.
const LEAD: f64 = 0.2;
/// An agent that is this many seconds ahead of the music leaves notes out.
const MAX_AHEAD: f64 = 2.0;
/// A request answered sooner makes no sound, such as one that YOLO mode approves.
const ASK_AFTER: f64 = 1.0;
/// Notes kept for a sound thread that does not take them.
const MAX_UNPLAYED: usize = 256;
/// Maximum number of recent tool calls tracked per groove.
const MAX_CALLS: usize = 32;
/// Beats a chord lasts.
const CHORD_BEATS: f64 = 8.0;
pub const MAX_VOLUME: u8 = 10;
/// What is left of the music while the user speaks, so that the microphone hears the voice above it.
const HUSH: f32 = 0.5;

/// Modulation depths in the range 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    pub cpu: f32,
    pub memory: f32,
    pub disk: f32,
}

impl Load {
    pub fn from_sample(sample: crate::processes::PerfSample, cores: usize, ram: u64) -> Self {
        let io = sample.disk_read.saturating_add(sample.disk_write) as f32;
        Self {
            cpu: (sample.cpu / (100.0 * cores.max(1) as f32)).clamp(0.0, 1.0).sqrt(),
            memory: if ram == 0 { 0.0 } else { (sample.memory as f32 / ram as f32).min(1.0).sqrt() },
            disk: io / (io + 4.0 * 1024.0 * 1024.0),
        }
    }
}

/// Style selects instruments and scales mood tempo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoundStyle {
    #[default]
    Orbit,
    Focus,
    Drive,
    Reggae,
    Jazz,
    Chiptune,
    Marimba,
    #[serde(alias = "Guqin")]
    Erhu,
    Classic,
    Epic,
}

impl SoundStyle {
    pub const ALL: [Self; 10] = [
        Self::Orbit,
        Self::Focus,
        Self::Drive,
        Self::Reggae,
        Self::Jazz,
        Self::Chiptune,
        Self::Marimba,
        Self::Erhu,
        Self::Classic,
        Self::Epic,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Orbit => "Orbit",
            Self::Focus => "Focus",
            Self::Drive => "Drive",
            Self::Reggae => "Reggae",
            Self::Jazz => "Jazz",
            Self::Chiptune => "Chiptune",
            Self::Marimba => "Marimba",
            Self::Erhu => "Erhu",
            Self::Classic => "Classic",
            Self::Epic => "Epic",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Orbit => "Organ, strings and deep swells",
            Self::Focus => "Soft upright piano and a quiet drone",
            Self::Drive => "Club kick, claps and synth bass",
            Self::Reggae => "Steelpan and one-drop drums",
            Self::Jazz => "Muted trumpet and walking bass",
            Self::Chiptune => "C64 SID-style pulses and arpeggios",
            Self::Marimba => "Wooden mallets and hand drums",
            Self::Erhu => "Chinese dizi flute, guzheng and pipa",
            Self::Classic => "Original bells, plucks and drums",
            Self::Epic => "Massed low brass, racing strings and thunder drums",
        }
    }
}

/// The colours and the key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mood {
    #[default]
    Aurora,
    Ember,
    Mono,
}

/// Pitches are MIDI numbers.
#[derive(Clone, Copy)]
pub struct Key {
    pub bpm: f64,
    pub chords: [[u8; 4]; 4],
    /// Five notes that go with every chord.
    scale: [u8; 5],
}

const AURORA: Key = Key {
    bpm: 72.0,
    chords: [[50, 57, 64, 66], [47, 57, 62, 66], [43, 59, 62, 66], [45, 57, 62, 64]],
    scale: [62, 64, 66, 69, 71],
};
const EMBER: Key = Key {
    bpm: 64.0,
    chords: [[41, 56, 60, 67], [49, 56, 60, 65], [44, 55, 60, 63], [51, 55, 58, 60]],
    scale: [60, 63, 65, 68, 70],
};
const MONO: Key = Key {
    bpm: 56.0,
    chords: [[50, 53, 60, 64], [50, 57, 60, 64], [43, 59, 62, 64], [45, 55, 60, 64]],
    scale: [60, 62, 64, 67, 69],
};

impl Mood {
    pub const ALL: [Self; 3] = [Self::Aurora, Self::Ember, Self::Mono];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Aurora => "Aurora",
            Self::Ember => "Ember",
            Self::Mono => "Mono",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Aurora => Self::Ember,
            Self::Ember => Self::Mono,
            Self::Mono => Self::Aurora,
        }
    }

    pub const fn key(self) -> &'static Key {
        match self {
            Self::Aurora => &AURORA,
            Self::Ember => &EMBER,
            Self::Mono => &MONO,
        }
    }

    pub fn key_for(self, style: SoundStyle) -> Key {
        let mut key = *self.key();
        let pace = match style {
            SoundStyle::Epic => 1.5,
            SoundStyle::Drive => 5.0 / 3.0,
            SoundStyle::Reggae => 4.0 / 3.0,
            SoundStyle::Jazz => 1.5,
            SoundStyle::Chiptune => 2.0,
            SoundStyle::Marimba => 1.25,
            _ => 1.0,
        };
        key.bpm = (key.bpm * pace).round();
        // Keep the mood's tonal centre while changing chord voicings and agent notes together.
        let (chords, scale) = match style {
            SoundStyle::Epic => {
                ([[38, 57, 65, 76], [34, 53, 62, 69], [43, 50, 59, 69], [38, 57, 66, 76]], [62, 64, 67, 69, 72])
            }
            SoundStyle::Drive => {
                ([[38, 45, 50, 53], [34, 41, 46, 50], [36, 43, 48, 52], [41, 48, 53, 57]], [50, 53, 55, 57, 60])
            }
            SoundStyle::Reggae => {
                ([[50, 54, 57, 62], [43, 55, 59, 62], [45, 55, 61, 64], [47, 54, 59, 62]], [62, 64, 66, 69, 71])
            }
            SoundStyle::Jazz => {
                ([[40, 55, 62, 66], [45, 55, 61, 71], [38, 54, 61, 64], [47, 57, 63, 68]], [62, 64, 65, 69, 71])
            }
            SoundStyle::Marimba => {
                ([[47, 54, 59, 62], [43, 50, 55, 59], [38, 45, 50, 54], [45, 52, 57, 62]], [59, 62, 64, 66, 69])
            }
            SoundStyle::Erhu => {
                ([[38, 45, 57, 62], [45, 52, 57, 64], [43, 50, 57, 62], [38, 45, 54, 62]], [62, 64, 66, 69, 71])
            }
            _ => return key,
        };
        let transpose = |pitch: u8| pitch + key.scale[0] - AURORA.scale[0];
        key.chords = chords.map(|chord| chord.map(transpose));
        key.scale = scale.map(transpose);
        key
    }
}

impl Key {
    /// Seconds between two places a note can be.
    pub fn step(&self) -> f64 {
        60.0 / self.bpm / 4.0
    }

    pub fn chord_secs(&self) -> f64 {
        60.0 / self.bpm * CHORD_BEATS
    }

    /// Chord index at `secs` from the start.
    pub fn chord_index(&self, secs: f64) -> u64 {
        (secs.max(0.0) / self.chord_secs()) as u64
    }

    /// Seconds until the next chord/phrase boundary from `secs`.
    pub fn next_chord_wait(&self, secs: f64) -> f64 {
        let len = self.chord_secs();
        (self.chord_index(secs) + 1) as f64 * len - secs.max(0.0)
    }

    pub fn chord_at(&self, secs: f64) -> [u8; 4] {
        self.chords[(self.chord_index(secs) % 4) as usize]
    }

    pub(super) fn degree(&self, degree: i32) -> f32 {
        let octave = degree.div_euclid(5);
        hz(f32::from(self.scale[degree.rem_euclid(5) as usize]) + 12.0 * octave as f32)
    }
}

pub fn hz(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

/// Agent event with sound and record mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    /// Reads, searches or fetches.
    Look,
    Edit,
    /// Runs a command or any other tool.
    Run,
    Write,
    Think,
    Start,
    /// Waits for an answer.
    Ask,
    Done,
    Fail,
}

#[derive(Clone, Copy, Debug)]
pub struct Note {
    /// Seconds since the band started.
    pub at: f64,
    pub touch: Touch,
    /// How much of it, from 0 to 1. Larger edits are louder.
    pub weight: f32,
    pub hz: f32,
    /// From -1 on the left to 1 on the right.
    pub pan: f32,
}

/// What was done since Vibe Mode opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub looks: usize,
    pub edits: usize,
    pub runs: usize,
    pub finished: usize,
    pub failed: usize,
}

#[derive(Clone, Debug)]
struct Call {
    key: u64,
    failed: bool,
}

/// An agent on the record.
#[derive(Clone, Debug)]
pub struct Seat {
    pub id: String,
    pub status: AgentStatus,
    /// When it got that status.
    since: f64,
    pub notes: VecDeque<Note>,
    /// Where its melody is.
    degree: i32,
    dice: u64,
    pan: f32,
    calls: VecDeque<Call>,
    /// When it can play again.
    free_at: f64,
    next_ask: f64,
    last_think: f64,
    last_write: f64,
}

impl Seat {
    fn new(id: &str, status: AgentStatus, now: f64) -> Self {
        let seed = fnv_bytes(FNV_OFFSET, id.as_bytes());
        Self {
            id: id.to_owned(),
            status,
            since: now,
            notes: VecDeque::new(),
            degree: (seed >> 8) as i32 % 3,
            dice: seed | 1,
            pan: ((seed >> 16) % 141) as f32 / 100.0 - 0.7,
            calls: VecDeque::new(),
            free_at: 0.0,
            next_ask: now + ASK_AFTER,
            last_think: f64::NEG_INFINITY,
            last_write: f64::NEG_INFINITY,
        }
    }

    /// Next melody note, 1–2 steps from the previous note.
    fn wander(&mut self) -> i32 {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        let hop = [-2, -1, 1, 2][(self.dice >> 20) as usize % 4];
        let next = self.degree + hop;
        self.degree = if (-3..=6).contains(&next) { next } else { self.degree - hop };
        self.degree
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.status, AgentStatus::Running | AgentStatus::NeedsInput)
    }

    /// When it last did something.
    fn last_heard(&self) -> f64 {
        self.notes.back().map_or(self.since, |note| note.at.max(self.since))
    }
}

/// Audio-thread snapshot for next slice.
pub struct Score {
    pub mood: Mood,
    pub style: SoundStyle,
    pub load: Load,
    pub notes: Vec<Note>,
    pub working: usize,
    pub waiting: usize,
    /// Loudness from 0 to 1.
    pub gain: f32,
}

#[derive(Debug, Default)]
struct Stage {
    mood: Mood,
    style: SoundStyle,
    pending_style: Option<(SoundStyle, f64)>,
    load: Load,
    seats: Vec<Seat>,
    unplayed: VecDeque<Note>,
    tally: Tally,
}

impl Stage {
    fn apply_pending_style(&mut self, at: f64) -> bool {
        if let Some((target, switch_at)) = self.pending_style
            && at >= switch_at
        {
            self.style = target;
            self.pending_style = None;
            return true;
        }
        false
    }
}

impl Stage {
    fn seat(&mut self, id: &str, now: f64, initial: AgentStatus) -> usize {
        self.seats.iter().position(|seat| seat.id == id).unwrap_or_else(|| {
            self.seats.push(Seat::new(id, initial, now));
            self.seats.len() - 1
        })
    }

    /// Puts a note on the next free place of the grid. `steps` is how long the agent then pauses.
    fn play(&mut self, seat: usize, now: f64, steps: f64, touch: Touch, weight: f32, hz: f32) {
        let step = self.mood.key_for(self.style).step();
        let seat = &mut self.seats[seat];
        let at = ((now + LEAD).max(seat.free_at) / step - 1e-6).ceil() * step;
        let is_signal = matches!(touch, Touch::Ask | Touch::Done | Touch::Fail | Touch::Start);
        if at > now + MAX_AHEAD && !is_signal {
            return;
        }
        seat.free_at = at + steps * step;
        let note = Note { at, touch, weight, hz, pan: seat.pan };
        seat.notes.push_back(note);
        while seat.notes.front().is_some_and(|note| note.at < now - TURN) {
            seat.notes.pop_front();
        }
        self.unplayed.push_back(note);
        if self.unplayed.len() > MAX_UNPLAYED {
            self.unplayed.pop_front();
        }
    }

    fn hear(&mut self, now: f64, id: &str, subagent: Option<&str>, item: &TimelineItem) {
        let key = self.mood.key_for(self.style);
        // A provider subagent can keep working after its parent stops.
        let initial = if subagent.is_some() { AgentStatus::Idle } else { AgentStatus::Running };
        match item {
            TimelineItem::ToolCall { call_id, name, status, error, detail, .. } => {
                let seat = self.seat(id, now, initial);
                // Call IDs are local to a timeline, even when several share a groove.
                let seed = subagent.map_or(FNV_OFFSET, |id| fnv_bytes(fnv_bytes(FNV_OFFSET, id.as_bytes()), &[0xff]));
                let call = fnv_bytes(seed, call_id.as_bytes());
                let failed = status == "failed" || status == "error" || error.is_some();
                let calls = &mut self.seats[seat].calls;
                if let Some(known) = calls.iter_mut().find(|known| known.key == call) {
                    if !failed || known.failed {
                        return;
                    }
                    known.failed = true;
                } else {
                    if !call_id.is_empty() {
                        if calls.len() == MAX_CALLS {
                            calls.pop_front();
                        }
                        calls.push_back(Call { key: call, failed });
                    }
                    let touch = touch_of(name, detail.as_ref().map_or("", |d| d.kind.as_str()));
                    let lines = detail.as_ref().map_or(0, |d| {
                        let (added, removed) = d.diff_stats();
                        added + removed
                    });
                    match touch {
                        Touch::Look => self.tally.looks += 1,
                        Touch::Edit => self.tally.edits += 1,
                        _ => self.tally.runs += 1,
                    }
                    let weight = ((lines as f32 + 1.0).ln() / 6.0).clamp(0.0, 1.0);
                    let hz = match touch {
                        Touch::Look => key.degree(self.seats[seat].wander() + 5),
                        Touch::Run => hz(f32::from(key.chord_at(now + LEAD)[0]) + 12.0),
                        _ => key.degree(self.seats[seat].wander()),
                    };
                    self.play(seat, now, 1.0, touch, weight, hz);
                }
                if failed {
                    self.play(seat, now, 1.0, Touch::Fail, 0.4, key.degree(0) * 0.5);
                }
            }
            TimelineItem::AssistantMessage { .. } | TimelineItem::Reasoning { .. } => {
                let seat = self.seat(id, now, initial);
                let player = &mut self.seats[seat];
                let (last, touch, pause, up) = match item {
                    TimelineItem::Reasoning { .. } => (&mut player.last_think, Touch::Think, 6.0, -5),
                    _ => (&mut player.last_write, Touch::Write, 2.0, 0),
                };
                // Throttle chunks of each kind independently so a reply cannot silence a thought.
                if now - *last < pause * key.step() {
                    return;
                }
                *last = now;
                let hz = key.degree(player.wander() + up);
                self.play(seat, now, 1.0, touch, 0.5, hz);
            }
            TimelineItem::Error { .. } => {
                let seat = self.seat(id, now, initial);
                self.play(seat, now, 1.0, Touch::Fail, 0.6, key.degree(0) * 0.5);
            }
            _ => {}
        }
    }

    fn set_status(&mut self, now: f64, id: &str, status: AgentStatus) {
        let is_busy = matches!(status, AgentStatus::Running | AgentStatus::NeedsInput);
        let known = self.seats.iter().position(|seat| seat.id == id);
        if known.is_none() && !is_busy {
            return;
        }
        let was = known.map(|seat| self.seats[seat].status);
        if was == Some(status) {
            return;
        }
        let at = self.seat(id, now, status);
        let seat = &mut self.seats[at];
        let was_busy = was.is_some() && seat.is_busy();
        (seat.status, seat.since, seat.next_ask) = (status, now, now + ASK_AFTER);
        let chord = self.mood.key_for(self.style).chord_at(now + LEAD).map(|midi| hz(f32::from(midi) + 12.0));
        match status {
            AgentStatus::Running => {
                seat.last_think = f64::NEG_INFINITY;
                seat.last_write = f64::NEG_INFINITY;
                self.play(at, now, 1.0, Touch::Start, 0.5, chord[1]);
                self.play(at, now, 1.0, Touch::Start, 0.6, chord[0] * 2.0);
            }
            AgentStatus::Failed => {
                self.tally.failed += 1;
                self.play(at, now, 2.0, Touch::Fail, 0.8, chord[1]);
                self.play(at, now, 2.0, Touch::Fail, 1.0, chord[1] * 0.944);
            }
            AgentStatus::Idle | AgentStatus::Unread if was_busy => {
                self.tally.finished += 1;
                for (i, hz) in [chord[1], chord[2], chord[3], chord[0] * 4.0].into_iter().enumerate() {
                    self.play(at, now, 1.0, Touch::Done, 0.5 + 0.12 * i as f32, hz);
                }
            }
            _ => {}
        }
    }

    /// Lets those who wait ask again, and drops those who have been quiet for a turn.
    fn tick(&mut self, now: f64) {
        let key = self.mood.key_for(self.style);
        for at in 0..self.seats.len() {
            let seat = &mut self.seats[at];
            if seat.status == AgentStatus::NeedsInput && now >= seat.next_ask {
                seat.next_ask = now + key.chord_secs();
                // Rising unresolved note.
                self.play(at, now, 2.0, Touch::Ask, 0.8, key.degree(3));
                self.play(at, now, 2.0, Touch::Ask, 1.0, key.degree(6));
            }
        }
        self.seats.retain(|seat| seat.is_busy() || now - seat.last_heard() < TURN);
    }
}

fn touch_of(name: &str, kind: &str) -> Touch {
    match kind {
        "read" | "search" | "fetch" => return Touch::Look,
        "edit" | "write" => return Touch::Edit,
        "shell" | "sub_agent" | "worktree_setup" => return Touch::Run,
        _ => {}
    }
    let name = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["edit", "write", "patch", "create", "update"]) {
        Touch::Edit
    } else if has(&["read", "search", "grep", "glob", "list", "find", "fetch", "get", "view", "look"]) {
        Touch::Look
    } else {
        Touch::Run
    }
}

pub struct Band {
    started: Instant,
    stage: Mutex<Stage>,
    /// Quieter while the user speaks.
    hushed: AtomicBool,
    volume: AtomicU8,
    /// Smooth fade multiplier in `0.0..=1.0`, stored as `f32` bits.
    fade: AtomicU32,
    /// Current loudness as the bits of an `f32`.
    level: AtomicU32,
}

impl std::fmt::Debug for Band {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Band").finish_non_exhaustive()
    }
}

impl Default for Band {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            stage: Mutex::default(),
            hushed: AtomicBool::new(false),
            volume: AtomicU8::new(6),
            fade: AtomicU32::new(1.0f32.to_bits()),
            level: AtomicU32::new(0),
        }
    }
}

impl Band {
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Seconds since the band started.
    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Takes an entry an agent just wrote.
    pub fn hear(&self, agent_id: &str, item: &TimelineItem) {
        self.stage().hear(self.now(), agent_id, None, item);
    }

    pub fn hear_subagent(&self, parent: &str, child: &str, item: &TimelineItem) {
        self.stage().hear(self.now(), parent, Some(child), item);
    }

    pub fn set_status(&self, agent_id: &str, status: AgentStatus) {
        self.stage().set_status(self.now(), agent_id, status);
    }

    /// Gives an agent that is at work already its place, without a sound.
    pub fn seat(&self, agent_id: &str, status: AgentStatus) {
        let (mut stage, now) = (self.stage(), self.now());
        let at = stage.seat(agent_id, now, status);
        stage.seats[at].status = status;
    }

    pub fn leave(&self, agent_id: &str) {
        self.stage().seats.retain(|seat| seat.id != agent_id);
    }

    pub fn seats(&self) -> Vec<Seat> {
        let mut stage = self.stage();
        stage.tick(self.now());
        stage.seats.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.stage().seats.iter().any(Seat::is_busy)
    }

    pub fn tally(&self) -> Tally {
        self.stage().tally
    }

    pub fn clear_tally(&self) {
        self.stage().tally = Tally::default();
    }

    pub fn mood(&self) -> Mood {
        self.stage().mood
    }

    pub fn set_mood(&self, mood: Mood) {
        self.stage().mood = mood;
    }

    pub fn style(&self) -> SoundStyle {
        let mut stage = self.stage();
        stage.apply_pending_style(self.now());
        stage.style
    }

    pub fn set_style(&self, style: SoundStyle) {
        let mut stage = self.stage();
        stage.style = style;
        stage.pending_style = None;
    }

    /// Queues `style` to take effect on the next chord/phrase boundary of the current key.
    /// Returns seconds until that boundary on the band clock.
    pub fn schedule_style(&self, style: SoundStyle) -> f64 {
        let mut stage = self.stage();
        let now = self.now();
        stage.apply_pending_style(now);
        let wait = stage.mood.key_for(stage.style).next_chord_wait(now);
        stage.pending_style = Some((style, now + wait));
        wait
    }

    pub fn clear_pending_style(&self) {
        self.stage().pending_style = None;
    }

    #[cfg(test)]
    pub fn pending_style(&self) -> Option<(SoundStyle, f64)> {
        self.stage().pending_style
    }

    pub fn set_load(&self, load: Load) {
        self.stage().load = load;
    }

    pub fn volume(&self) -> u8 {
        self.volume.load(Ordering::Relaxed)
    }

    pub fn set_volume(&self, volume: u8) {
        self.volume.store(volume.min(MAX_VOLUME), Ordering::Relaxed);
    }

    pub fn hush(&self, on: bool) {
        self.hushed.store(on, Ordering::Relaxed);
    }

    pub fn fade(&self) -> f32 {
        f32::from_bits(self.fade.load(Ordering::Relaxed))
    }

    pub fn set_fade(&self, gain: f32) {
        self.fade.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn set_level(&self, level: f32) {
        self.level.store(level.to_bits(), Ordering::Relaxed);
    }

    /// What to play next. Each note comes once.
    pub fn score(&self) -> Score {
        self.score_at(self.now())
    }

    /// Like [`Self::score`], applying any queued musical-boundary style switch at `clock`.
    pub(crate) fn score_at(&self, clock: f64) -> Score {
        let mut stage = self.stage();
        stage.apply_pending_style(clock);
        stage.tick(self.now());
        let count = |status| stage.seats.iter().filter(|seat| seat.status == status).count();
        let loudness = f32::from(self.volume()) / f32::from(MAX_VOLUME);
        Score {
            mood: stage.mood,
            style: stage.style,
            load: stage.load,
            working: count(AgentStatus::Running),
            waiting: count(AgentStatus::NeedsInput),
            gain: loudness * loudness * if self.hushed.load(Ordering::Relaxed) { HUSH } else { 1.0 } * self.fade(),
            notes: stage.unplayed.drain(..).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(value: serde_json::Value) -> TimelineItem {
        serde_json::from_value(value).unwrap()
    }

    fn call(id: &str, kind: &str, status: &str) -> TimelineItem {
        item(json!({"type": "tool_call", "callId": id, "name": "x", "status": status, "detail": {"type": kind}}))
    }

    fn touches(stage: &Stage) -> Vec<Touch> {
        stage.seats[0].notes.iter().map(|note| note.touch).collect()
    }

    #[test]
    fn resources_scale_to_the_machine_and_reach_the_score() {
        use crate::processes::PerfSample;
        let sample =
            PerfSample { cpu: 200.0, memory: 256, disk_read: 1 << 20, disk_write: 3 << 20, ..Default::default() };
        let band = Band::default();
        band.set_load(Load::from_sample(sample, 8, 1024));
        assert_eq!(band.score().load, Load { cpu: 0.5, memory: 0.5, disk: 0.5 });
        let over = PerfSample { disk_read: u64::MAX, ..sample };
        assert_eq!(Load::from_sample(over, 0, 0), Load { cpu: 1.0, memory: 0.0, disk: 1.0 });
    }

    #[test]
    fn the_music_goes_on_quieter_while_the_user_speaks() {
        let band = Band::default();
        let full = band.score().gain;
        band.hush(true);
        let hushed = band.score().gain;
        assert!(hushed > 0.0 && hushed < full);
        band.hush(false);
        assert_eq!(band.score().gain, full);
    }

    #[test]
    fn fade_multiplier_scales_score_gain_and_clamps_bounds() {
        let band = Band::default();
        let full = band.score().gain;
        assert!(full > 0.0);
        band.set_fade(0.5);
        assert!((band.score().gain - full * 0.5).abs() < 1e-6);
        band.set_fade(0.0);
        assert_eq!(band.score().gain, 0.0);
        band.set_fade(-0.5);
        assert_eq!(band.fade(), 0.0);
        band.set_fade(2.0);
        assert_eq!(band.fade(), 1.0);
        assert_eq!(band.score().gain, full);
    }

    #[test]
    fn thinking_and_writing_have_independent_rhythms() {
        let mut stage = Stage::default();
        let think = item(json!({"type": "reasoning", "text": "…"}));
        let write = item(json!({"type": "assistant_message", "text": "…"}));
        let step = stage.mood.key().step();
        for i in 0..60 {
            let now = i as f64 * step / 10.0;
            stage.hear(now, "a", None, &write);
            stage.hear(now, "a", None, &think);
        }
        stage.hear(6.0 * step, "a", None, &think);
        assert_eq!(touches(&stage), [Touch::Write, Touch::Think, Touch::Write, Touch::Write, Touch::Think]);
    }

    #[test]
    fn a_tool_error_without_a_failed_status_sounds_once() {
        let mut stage = Stage::default();
        let failed = item(json!({
            "type": "tool_call", "callId": "c", "name": "test", "status": "completed", "error": "denied"
        }));
        stage.hear(0.0, "a", None, &failed);
        stage.hear(0.1, "a", None, &failed);
        assert_eq!(touches(&stage), [Touch::Run, Touch::Fail]);
    }

    #[test]
    fn a_tool_call_sounds_once_and_its_failure_once() {
        let mut stage = Stage::default();
        for status in ["running", "running", "completed"] {
            stage.hear(0.0, "a", None, &call("1", "read", status));
        }
        stage.hear(0.1, "a", None, &call("2", "edit", "running"));
        for _ in 0..3 {
            stage.hear(0.2, "a", None, &call("2", "edit", "failed"));
        }
        stage.hear(0.3, "a", None, &call("3", "shell", "running"));
        assert_eq!(touches(&stage), [Touch::Look, Touch::Edit, Touch::Fail, Touch::Run]);
        assert_eq!(stage.tally, Tally { looks: 1, edits: 1, runs: 1, ..Tally::default() });
    }

    #[test]
    fn notes_are_on_the_grid_and_in_the_future() {
        let mut stage = Stage::default();
        for i in 0..5 {
            stage.hear(3.21, "a", None, &call(&i.to_string(), "read", "running"));
        }
        let step = stage.mood.key().step();
        let notes = &stage.seats[0].notes;
        assert_eq!(notes.len(), 5);
        for (note, next) in notes.iter().zip(notes.iter().skip(1)) {
            assert!(note.at >= 3.21 + LEAD - 1e-9);
            assert!((note.at / step - (note.at / step).round()).abs() < 1e-6);
            assert!((next.at - note.at - step).abs() < 1e-6, "one after the other");
        }
    }

    #[test]
    fn a_burst_does_not_queue_for_long() {
        let mut stage = Stage::default();
        for i in 0..500 {
            stage.hear(0.0, "a", None, &call(&i.to_string(), "read", "running"));
        }
        assert!(stage.seats[0].notes.back().unwrap().at <= MAX_AHEAD + 1e-6);
        assert!(stage.unplayed.len() <= MAX_UNPLAYED);
        assert_eq!(stage.tally.looks, 500);
    }

    #[test]
    fn a_question_repeats_until_it_is_answered() {
        let mut stage = Stage::default();
        stage.set_status(0.0, "a", AgentStatus::NeedsInput);
        stage.tick(0.5);
        assert!(touches(&stage).is_empty(), "an answer within a second leaves it silent");
        stage.tick(1.1);
        stage.tick(1.2);
        assert_eq!(touches(&stage), [Touch::Ask, Touch::Ask]);
        stage.tick(1.2 + stage.mood.key().chord_secs());
        assert_eq!(touches(&stage).len(), 4);
        stage.set_status(9.0, "a", AgentStatus::Running);
        stage.tick(60.0);
        assert_eq!(touches(&stage)[4..], [Touch::Start, Touch::Start]);
    }

    #[test]
    fn a_finished_turn_resolves_once_and_then_leaves_the_record() {
        let mut stage = Stage::default();
        stage.set_status(0.0, "idle", AgentStatus::Idle);
        assert!(stage.seats.is_empty(), "idle agents have no groove");
        stage.set_status(0.0, "a", AgentStatus::Running);
        stage.set_status(5.0, "a", AgentStatus::Unread);
        stage.set_status(6.0, "a", AgentStatus::Idle);
        assert_eq!(touches(&stage).iter().filter(|t| **t == Touch::Done).count(), 4);
        assert_eq!(stage.tally.finished, 1);
        stage.tick(6.0 + TURN + 2.0);
        assert!(stage.seats.is_empty());
    }

    #[test]
    fn scheduled_style_switches_at_chord_boundary_and_can_be_cancelled() {
        let key = Mood::Aurora.key_for(SoundStyle::Orbit);
        let len = key.chord_secs();
        assert!((key.next_chord_wait(0.0) - len).abs() < 1e-6);
        assert!((key.next_chord_wait(1.25) - (len - 1.25)).abs() < 1e-6);
        assert!((key.next_chord_wait(len + 0.5) - (len - 0.5)).abs() < 1e-6);

        let band = Band::default();
        band.set_style(SoundStyle::Orbit);
        let wait = band.schedule_style(SoundStyle::Jazz);
        assert!(wait > 0.0 && wait <= len);
        let (target, at) = band.pending_style().expect("pending style queued");
        assert_eq!(target, SoundStyle::Jazz);
        assert_eq!(band.score_at(at - 0.01).style, SoundStyle::Orbit);
        assert_eq!(band.score_at(at).style, SoundStyle::Jazz);
        assert!(band.pending_style().is_none());

        // Manual style selection cancels any queued boundary switch immediately.
        band.schedule_style(SoundStyle::Drive);
        assert!(band.pending_style().is_some());
        band.set_style(SoundStyle::Focus);
        assert!(band.pending_style().is_none());
        assert_eq!(band.style(), SoundStyle::Focus);

        // Explicit cancellation drops the queued switch without changing style.
        band.schedule_style(SoundStyle::Erhu);
        band.clear_pending_style();
        assert!(band.pending_style().is_none());
        assert_eq!(band.style(), SoundStyle::Focus);
    }
}
