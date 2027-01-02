//! Plays the [`Band`] and arena effects through the system's audio player, or on macOS and Windows
//! straight on the sound device.

use crate::band::{Band, Load, Mood, Note, Score, SoundStyle, Touch, hz};
use std::f32::consts::{FRAC_PI_4, TAU};
use std::io::Write;
#[cfg(not(any(target_os = "macos", windows)))]
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::time::{Duration, Instant};

pub mod effects;
pub(crate) mod pcm;
mod pcm_codec;
mod samples;
mod sid;
mod silk;
use sid::Patch;

const RATE: usize = 48_000;
const DT: f32 = 1.0 / RATE as f32;
/// Frames made at a time, 10 ms.
const BLOCK: usize = 480;
/// Audio lookahead buffer (s).
const AHEAD: f64 = 0.12;
/// Maximum lag (s) before skipping missed music.
const MAX_LATE: f64 = 0.25;
const MAX_VOICES: usize = 96;
const CROSSFADE: usize = RATE * 2;
/// A player that ends sooner cannot play this, and the next one is tried.
const PLAYS: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Synthesizer
// ---------------------------------------------------------------------------

/// `turns` is the phase from 0 to 1.
fn sine(turns: f32) -> f32 {
    ((turns - turns.floor()) * TAU).sin()
}

fn grain(sample: usize) -> f32 {
    let n = (sample as u32).wrapping_mul(0x9e3779b9);
    let bits = (n ^ (n >> 16)).wrapping_mul(0x85ebca6b);
    bits as i32 as f32 / 2147483648.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tone {
    Note(Touch),
    /// A note of the chord below everything.
    Pad(SoundStyle),
    Pedal,
    Felt,
    Pulse,
    Strings,
    Swell,
    Chank,
    Bass,
    Rim,
    Steelpan,
    Shaker,
    Keys,
    Brush,
    Sid(Patch),
    Marimba,
    HandDrum,
    WarDrum,
    LowHorns,
    Spiccato,
    Riser,
    Erhu {
        from: f32,
    },
    Guzheng,
    Dizi,
    Pipa,
    Chime,
    Brass,
    Upright,
    Kick,
    Clap,
    Hat,
    SynthBass,
    Organ,
}

struct Voice {
    tone: Tone,
    hz: f32,
    left: f32,
    right: f32,
    /// How much of it echoes.
    wet: f32,
    /// Frames until it starts.
    wait: usize,
    age: usize,
    release: Option<usize>,
    /// Frames it lasts.
    life: usize,
    cursor: f64,
    phase: f32,
    second: f32,
    /// Two levels that fall with every frame, and by how much.
    slow: f32,
    fast: f32,
    slow_fall: f32,
    fast_fall: f32,
}

impl Voice {
    fn new(tone: Tone, hz: f32, gain: f32, pan: f32, wait: usize, seconds: f32) -> Self {
        // Seconds to fall to a third, for the body and for the attack of the sound.
        let (slow, fast, wet) = match tone {
            Tone::Note(Touch::Look) => (0.42, 0.10, 0.55),
            Tone::Note(Touch::Edit) => (0.34, 0.045, 0.35),
            Tone::Note(Touch::Run) => (0.16, 0.022, 0.12),
            Tone::Note(Touch::Write) => (0.30, 0.20, 0.45),
            Tone::Note(Touch::Think) => (1.0, 0.5, 0.7),
            Tone::Note(Touch::Start) => (0.40, 0.08, 0.45),
            Tone::Note(Touch::Ask) => (0.60, 0.25, 0.5),
            Tone::Note(Touch::Done) => (0.75, 0.10, 0.6),
            Tone::Note(Touch::Fail) => (0.28, 0.16, 0.3),
            Tone::Pad(_) => (1.0, 1.0, 0.4),
            Tone::Felt => (1.25, 0.08, 0.43),
            Tone::Pedal => (0.32, 0.022, 0.10),
            Tone::Pulse => (0.14, 0.047, 0.18),
            Tone::Swell => (1.25, 0.13, 0.48),
            Tone::Strings => (1.5, 0.12, 0.46),
            Tone::Chank => (0.050, 0.016, 0.25),
            Tone::Bass => (0.48, 0.10, 0.09),
            Tone::Rim => (0.038, 0.008, 0.26),
            Tone::Steelpan => (0.38, 0.075, 0.25),
            Tone::Shaker => (0.025, 0.012, 0.06),
            Tone::Keys => (0.52, 0.12, 0.32),
            Tone::Brush => (0.072, 0.025, 0.09),
            Tone::Sid(patch) => patch.envelope(),
            Tone::Marimba => (0.26, 0.027, 0.07),
            Tone::WarDrum => (0.39, 0.028, 0.28),
            Tone::LowHorns => (1.65, 0.080, 0.32),
            Tone::Spiccato => (0.105, 0.026, 0.19),
            Tone::Riser => (1.0, 0.1, 0.48),
            Tone::HandDrum => (0.093, 0.021, 0.15),
            Tone::Erhu { .. } => (1.0, 0.14, 0.24),
            Tone::Guzheng => (1.0, 0.05, 0.36),
            Tone::Dizi => (1.4, 0.045, 0.35),
            Tone::Pipa => (0.135, 0.023, 0.18),
            Tone::Chime => (0.93, 0.20, 0.46),
            Tone::Brass => (0.68, 0.055, 0.15),
            Tone::Upright => (0.23, 0.017, 0.04),
            Tone::Kick => (0.118, 0.018, 0.005),
            Tone::Clap => (0.066, 0.007, 0.14),
            Tone::Hat => (0.036, 0.009, 0.04),
            Tone::SynthBass => (0.16, 0.047, 0.055),
            Tone::Organ => (0.115, 0.013, 0.12),
        };
        let angle = (pan.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
        Self {
            tone,
            hz,
            left: gain * angle.cos(),
            right: gain * angle.sin(),
            wet,
            wait,
            age: 0,
            release: None,
            life: (seconds * RATE as f32) as usize,
            cursor: 0.0,
            phase: 0.0,
            second: 0.0,
            slow: 1.0,
            fast: 1.0,
            slow_fall: (-DT / slow).exp(),
            fast_fall: (-DT / fast).exp(),
        }
    }

    fn next(&mut self) -> f32 {
        let t = self.age as f32 * DT;
        let left = (self.life - self.age) as f32 * DT;
        self.age += 1;
        self.slow *= self.slow_fall;
        self.fast *= self.fast_fall;
        let rise = |seconds: f32| (t / seconds).min(1.0);
        // Second-oscillator ratio, detune, and timbre.
        let (ratio, bend, out) = match self.tone {
            Tone::Note(Touch::Look) => {
                let body = sine(self.phase + 0.26 * self.fast * sine(self.second));
                (3.5, 1.0, body * self.slow * rise(0.004) * 0.8)
            }
            Tone::Note(Touch::Edit | Touch::Start) => {
                let body = sine(self.phase) * self.slow + 0.34 * sine(self.second) * self.fast;
                (5.4, 1.0, body * rise(0.003))
            }
            Tone::Note(Touch::Run) => {
                let body = sine(self.phase) + 0.35 * sine(self.second);
                (2.0, 1.0 + 0.9 * self.fast, body * self.slow * rise(0.003) * 1.1)
            }
            Tone::Note(Touch::Write) => {
                let vibrato = 1.0 + 0.004 * sine(5.1 * t) * rise(0.3);
                let body = sine(self.phase) + 0.15 * sine(self.second);
                (2.0, vibrato, body * self.slow * rise(0.05) * 0.6)
            }
            Tone::Note(Touch::Think) => {
                let swell = rise(0.5) * (left / 0.7).min(1.0);
                (1.005, 1.0, (sine(self.phase) + sine(self.second)) * swell * swell * 0.3)
            }
            Tone::Note(Touch::Ask) => {
                let body = sine(self.phase + 0.12 * self.fast * sine(self.second));
                (2.0, 1.0, body * self.slow * rise(0.012))
            }
            Tone::Note(Touch::Done) => {
                let body = sine(self.phase + 0.10 * self.fast * sine(self.second));
                (3.0, 1.0, body * self.slow * rise(0.005))
            }
            Tone::Note(Touch::Fail) => {
                let body = sine(self.phase + 0.30 * self.fast * sine(self.second));
                (1.41, 1.0, body * self.slow * rise(0.01) * 0.9)
            }
            Tone::Pad(SoundStyle::Epic) => {
                let bloom = rise(3.2) * (left / 2.6).min(1.0);
                let brass = sine(self.phase + 0.16 * bloom * sine(self.second));
                let edge = sine(2.0 * self.phase) + 0.46 * sine(3.0 * self.phase);
                (1.004, 1.0, (brass + 0.48 * sine(self.second) + 0.42 * bloom * edge) * bloom)
            }
            Tone::Pad(SoundStyle::Orbit) => {
                let swell = rise(1.15) * (left / 2.6).min(1.0);
                let bow = 0.76 + 0.24 * sine(0.19 * t + self.hz * 0.013);
                let pipes = sine(self.phase) + 0.34 * sine(self.phase * 2.0) + 0.16 * sine(self.phase * 3.0);
                let strings = sine(self.second + 0.04 * sine(t * 4.6)) + 0.19 * sine(4.0 * self.second);
                (1.002, 1.0, (pipes * 0.61 + strings * 0.42 * bow) * swell)
            }
            Tone::Pad(SoundStyle::Focus) => {
                let swell = rise(2.5) * (left / 2.6).min(1.0);
                let breath = 0.12 * sine(0.23 * t + self.hz * 0.02);
                (1.0016, 1.0, (sine(self.phase) + sine(self.second)) * swell * (0.59 + breath))
            }
            Tone::Pad(_) => {
                let swell = rise(2.2) * (left / 3.0).min(1.0);
                let warm = |phase: f32| sine(phase) + 0.18 * sine(2.0 * phase) + 0.07 * sine(3.0 * phase);
                (1.0035, 1.0, (warm(self.phase) + warm(self.second)) * 0.5 * swell)
            }
            Tone::Felt => {
                let body = self.piano() + 0.17 * sine(self.phase) * self.slow * rise(0.024);
                (1.0, 1.0, body * rise(0.005) * (left / 0.24).min(1.0))
            }
            Tone::Strings => {
                let bow = rise(0.30) * (left / 0.65).min(1.0);
                (1.0, 1.0, self.strings() * bow)
            }
            Tone::Pulse => {
                let sync = sine(self.phase + self.fast * 0.62 * sine(self.second));
                let bite = (2.8 * sync).tanh() + 0.29 * sine(self.phase * 3.0);
                (2.0, 1.0, bite * self.slow * rise(0.003))
            }
            Tone::Clap => {
                let burst = if t < 0.033 { (1.0 - (t * 90.0).fract()).powi(3) } else { 0.0 };
                let sand = grain(self.age / 4) - 0.45 * grain(self.age / 10);
                (1.0, 1.0, sand * (burst + self.slow * 0.63) * rise(0.001))
            }
            Tone::Kick => {
                let thump = sine(self.phase) + 0.16 * self.fast * grain(self.age);
                (1.0, 1.0 + 3.4 * self.fast, (1.55 * thump).tanh() * self.slow * rise(0.001))
            }
            Tone::Hat => {
                let hiss = grain(self.age) - grain(self.age - 1);
                (1.0, 1.0, (hiss + 0.22 * sine(self.phase)) * self.slow * rise(0.001))
            }
            Tone::SynthBass => {
                let sweep = 0.28 + 2.7 * self.fast;
                let growl = sine(self.phase + sweep * sine(self.second));
                let sub = sine(self.phase) + 0.4 * sine(2.0 * self.phase);
                (2.0, 1.0, (1.4 * growl + sub).tanh() * self.slow * rise(0.006))
            }
            Tone::Organ => {
                let pipes = sine(self.phase) + 0.52 * sine(self.second) + 0.35 * sine(3.0 * self.phase);
                (2.004, 1.0, pipes * rise(0.005) * self.slow)
            }
            Tone::Pedal => {
                let bass = sine(self.phase) + 0.24 * sine(self.second);
                (2.0, 1.0 + 0.48 * self.fast, bass * self.slow * rise(0.006))
            }
            Tone::Swell => {
                let bloom = sine(self.phase) + 0.36 * sine(self.second) + 0.12 * sine(self.phase * 3.0);
                (2.003, 1.0 + 0.08 * self.fast, bloom * self.slow * rise(0.16))
            }
            Tone::Chank => {
                let pick = grain(self.age) * 0.29 * self.fast;
                let string = sine(self.phase + 0.36 * self.fast * sine(self.second));
                let body = string + 0.52 * sine(2.0 * self.phase) + 0.29 * sine(4.0 * self.phase);
                (3.006, 1.0, (body * self.slow + pick) * rise(0.001))
            }
            Tone::Bass => {
                let body = sine(self.phase) + 0.38 * sine(self.second) + 0.13 * sine(self.phase * 3.0) * self.fast;
                (2.0, 1.0 + 0.018 * self.fast, body * rise(0.011) * self.slow)
            }
            Tone::Rim => {
                let click = sine(self.phase + 0.51 * self.fast * sine(self.second));
                (3.73, 1.0, click * rise(0.001) * self.slow)
            }
            Tone::Steelpan => {
                let ring = (sine(self.phase) + 0.41 * sine(self.second)) * self.slow;
                (2.006, 1.0, self.pan_drum() * 1.61 + ring * 0.37 * rise(0.007))
            }
            Tone::Shaker => {
                let grain = sine(self.phase + 2.2 * sine(self.second));
                (1.413, 1.0, grain * rise(0.004) * self.slow)
            }
            Tone::Keys => {
                let strings = sine(self.phase) + 0.30 * sine(self.second) + 0.2 * sine(3.0 * self.phase);
                let hammer = 0.2 * sine(4.02 * self.hz * t) + 0.047 * grain(self.age);
                (2.004, 1.0, (strings * self.slow + hammer * self.fast) * rise(0.006))
            }
            Tone::Brass => {
                let bend = 1.0 - 0.048 * self.fast + 0.006 * sine(5.7 * t) * rise(0.3);
                let breath = rise(0.027) * (left / 0.097).min(1.0);
                (1.0, 1.0, self.trumpet(bend) * breath)
            }
            Tone::Upright => {
                let body = self.upright() + 0.22 * sine(self.phase) * self.slow;
                (1.0, 1.0, body * rise(0.002) * (left / 0.12).min(1.0))
            }
            Tone::Brush => {
                let sand = grain(self.age) - 0.6 * grain(self.age - 1);
                let ride = sine(self.phase) + 0.67 * sine(self.second);
                (1.483, 1.0, (sand + 0.32 * ride) * rise(0.007) * self.slow)
            }
            Tone::Sid(ref mut patch) => {
                let (bend, sample) = patch.next(self.age - 1, self.phase, self.hz, self.fast);
                (1.0, bend, sample * self.slow * rise(0.002))
            }
            Tone::Marimba => {
                let bar = self.marimba() + 0.22 * sine(self.phase) * self.slow;
                (1.0, 1.0, bar * (left / 0.13).min(1.0))
            }
            Tone::WarDrum => {
                // A falling skin transient, a second shell mode and a broad low tail.
                let mallet = (grain(self.age / 5) + 0.4 * grain(self.age)) * self.fast;
                let shell = sine(self.phase) + 0.44 * sine(self.second) * self.slow;
                let hit = (1.6 * shell + 0.59 * mallet).tanh();
                (1.61, 1.0 + 1.55 * self.fast, hit * rise(0.0015) * self.slow)
            }
            Tone::LowHorns => {
                // Detuned low players open up into bright overtones as the air pressure rises.
                let air = rise(0.052) * (left / 0.42).min(1.0);
                let lip = sine(self.phase) + 0.76 * sine(self.second);
                let flare = sine(self.phase * 2.0) + 0.64 * sine(self.second * 3.0)
                    + 0.33 * sine(self.phase * 5.0) + 0.18 * sine(self.second * 7.0);
                let horn = (lip + flare * (0.32 + 0.53 * air)).tanh();
                (1.006, 1.0 - 0.028 * self.fast, horn * air * (0.48 + 0.52 * self.slow))
            }
            Tone::Spiccato => {
                let bite = 0.34 * self.fast * grain(self.age / 3);
                let bow = sine(self.phase + 0.084 * sine(self.second)) + 0.47 * sine(2.0 * self.phase)
                    + 0.28 * sine(3.0 * self.second) + 0.18 * sine(5.0 * self.phase);
                (0.996, 1.0 + 0.016 * self.fast, (bow + bite) * rise(0.012) * self.slow)
            }
            Tone::Riser => {
                let lift = t / (t + left);
                let rush = 0.45 * grain(self.age / 7) + 0.22 * grain(self.age);
                (1.005, 1.0 + lift * lift, (rush + 0.48 * sine(self.phase)) * lift * lift)
            }
            Tone::HandDrum => {
                let skin = sine(self.phase) + 0.47 * sine(self.second) * self.fast;
                (1.59, 1.0 + 0.56 * self.fast, skin * self.slow * rise(0.002))
            }
            Tone::Erhu { from } => (1.0, 1.0, self.erhu(t, left, from)),
            Tone::Guzheng => (1.0, 1.0, self.guzheng(t)),
            Tone::Dizi => self.dizi(t, left),
            Tone::Pipa => (2.005, 1.0 + 0.008 * self.fast, self.pipa(t)),
            Tone::Chime => {
                let bronze = sine(self.phase) + 0.39 * sine(self.second) + 0.18 * sine(4.12 * self.hz * t) * self.fast;
                (2.73, 1.0, bronze * rise(0.008) * self.slow)
            }
        };
        let step = self.hz * bend * DT;
        self.phase = (self.phase + step).fract();
        self.second = (self.second + step * ratio).fract();
        let fade = self.release.map_or(1.0, |end| end.saturating_sub(self.age) as f32 * DT);
        out * (left / 0.03).min(1.0) * fade
    }
}

/// Four delay lines that feed each other.
struct Hall {
    lines: [Vec<f32>; 4],
    at: [usize; 4],
    dull: [f32; 4],
}

impl Hall {
    fn new() -> Self {
        Self { lines: [1933, 2467, 3181, 3697].map(|len| vec![0.0; len]), at: [0; 4], dull: [0.0; 4] }
    }

    fn next(&mut self, left: f32, right: f32) -> (f32, f32) {
        const KEEP: f32 = 0.80;
        let mut out = [0.0; 4];
        for i in 0..4 {
            self.dull[i] += (self.lines[i][self.at[i]] - self.dull[i]) * 0.38;
            out[i] = self.dull[i];
        }
        let half = out.iter().sum::<f32>() * 0.5;
        for i in 0..4 {
            let dry = if i % 2 == 0 { left } else { right };
            self.lines[i][self.at[i]] = dry * 0.5 + (half - out[i]) * KEEP;
            self.at[i] = (self.at[i] + 1) % self.lines[i].len();
        }
        (out[0] + out[2] * 0.7, out[1] + out[3] * 0.7)
    }
}

/// Ping-pong stereo delay.
struct Echo {
    left: Vec<f32>,
    right: Vec<f32>,
    at: usize,
}

impl Echo {
    fn new(seconds: f64) -> Self {
        let len = ((seconds * RATE as f64) as usize).max(1);
        Self { left: vec![0.0; len], right: vec![0.0; len], at: 0 }
    }

    fn next(&mut self, left: f32, right: f32) -> (f32, f32) {
        let (l, r) = (self.left[self.at], self.right[self.at]);
        self.left[self.at] = left + r * 0.36;
        self.right[self.at] = right + l * 0.36;
        self.at = (self.at + 1) % self.left.len();
        (l, r)
    }
}

/// Merge unisons on each grid step. Questions and failures get the first voices.
fn arrange(notes: &mut Vec<Note>, style: SoundStyle) {
    if notes.len() < 2 {
        return;
    }
    let priority = |n: &Note| match n.touch {
        Touch::Ask => 0,
        Touch::Fail => 1,
        Touch::Done => 2,
        Touch::Start | Touch::Think | Touch::Look | Touch::Edit | Touch::Run => 3,
        Touch::Write => 4,
    };
    notes.sort_by(|a, b| a.at.total_cmp(&b.at).then_with(|| priority(a).cmp(&priority(b))));
    let limit = if style == SoundStyle::Focus { 2 } else { 4 };
    let mut used = 0;
    let mut first = 0;
    for i in 0..notes.len() {
        let note = notes[i];
        if note.at != notes[first].at {
            first = used;
        }
        if let Some(other) = notes[first..used].iter_mut().find(|n| n.touch == note.touch && n.hz == note.hz) {
            other.weight = other.weight.max(note.weight);
        } else if used - first < limit {
            notes[used] = note;
            used += 1;
        }
    }
    notes.truncate(used);
}

struct Fade {
    previous: Box<Synth>,
    elapsed: usize,
}

pub struct Synth {
    fade: Option<Fade>,
    voices: Vec<Voice>,
    /// Notes that start after the current block.
    upcoming: Vec<Note>,
    hall: Hall,
    echo: Echo,
    /// The chord that plays.
    chord: Option<(Mood, SoundStyle, u64)>,
    last_swell: Option<f64>,
    load: Load,
    gain: f32,
    /// Chord volume scaling with active agent count.
    pads: f32,
    level: f32,
}

impl Synth {
    pub fn new() -> Self {
        Self {
            fade: None,
            voices: Vec::new(),
            upcoming: Vec::new(),
            hall: Hall::new(),
            echo: Echo::new(Mood::default().key().step() * 3.0),
            chord: None,
            last_swell: None,
            load: Load::default(),
            gain: 0.0,
            pads: 0.0,
            level: 0.0,
        }
    }

    fn add(&mut self, voice: Voice) {
        if self.voices.len() < MAX_VOICES {
            self.voices.push(voice);
        }
    }

    fn change_chord(&mut self, mood: Mood, style: SoundStyle, clock: f64) {
        let key = mood.key_for(style);
        let now = (mood, style, key.chord_index(clock));
        if self.chord == Some(now) {
            return;
        }
        if self.chord.is_none_or(|(before, sound, _)| before.key_for(sound).bpm != key.bpm) {
            self.echo = Echo::new(key.step() * 3.0);
        }
        if self.chord.is_some_and(|(before, sound, _)| (before, sound) != (mood, style)) {
            for voice in &mut self.voices {
                voice.release.get_or_insert(voice.age + RATE);
            }
        }
        self.chord = Some(now);
        if !matches!(style, SoundStyle::Orbit | SoundStyle::Focus | SoundStyle::Classic | SoundStyle::Epic) {
            return;
        }
        for (i, midi) in key.chord_at(clock).into_iter().enumerate() {
            let pan = if style == SoundStyle::Epic {
                [0.0, -0.74, 0.74, -0.32][i]
            } else {
                [0.0, -0.5, 0.5, 0.15][i]
            };
            let bed = match style {
                SoundStyle::Classic => 0.42,
                SoundStyle::Focus => 0.38,
                _ => 1.0,
            };
            let gain = [0.10, 0.075, 0.065, 0.05][i] * bed;
            let seconds = key.chord_secs() as f32 + 2.6;
            let pitch = hz(f32::from(midi));
            self.add(Voice::new(Tone::Pad(style), pitch, gain, pan, 0, seconds));
            if i == 0 && style == SoundStyle::Orbit {
                self.add(Voice::new(Tone::Pad(style), pitch * 0.5, 0.11, 0.0, 0, seconds));
            }
        }
    }

    fn sequence(&mut self, clock: f64, end: f64, score: &Score) {
        if score.working == 0 || score.style == SoundStyle::Classic {
            return;
        }
        let key = score.mood.key_for(score.style);
        let step = key.step() * 2.0;
        for beat in (clock / step).ceil() as usize..(end / step).ceil() as usize {
            let at = beat as f64 * step;
            let wait = ((at - clock) * RATE as f64).round() as usize;
            let chord = key.chord_at(at);
            let n = beat % 16;
            let pitch = |i: usize| hz(f32::from(chord[i]));
            let pan = if (beat / 2).is_multiple_of(2) { -0.48 } else { 0.48 };
            // Accents align to agent note grid.
            if matches!(n, 3 | 11) {
                let gain = if score.style == SoundStyle::Focus { 0.024 } else { 0.082 };
                if self.load.cpu > 0.02 && score.style != SoundStyle::Chiptune {
                    let accent = match score.style {
                        SoundStyle::Drive => Tone::Pulse,
                        SoundStyle::Reggae => Tone::Organ,
                        SoundStyle::Jazz => Tone::Brush,
                        SoundStyle::Erhu => Tone::Pipa,
                        SoundStyle::Marimba => Tone::HandDrum,
                        SoundStyle::Orbit => Tone::Swell,
                        _ => Tone::Felt,
                    };
                    self.add(Voice::new(accent, pitch(3), gain * self.load.cpu, -pan, wait, 1.8));
                }
            }
            match score.style {
                SoundStyle::Erhu => self.silk(&key, beat, wait),
                SoundStyle::Jazz => {
                    let swing = wait + if n % 2 == 1 { (step * RATE as f64 / 3.0) as usize } else { 0 };
                    if n.is_multiple_of(2) {
                        let walk = [0, 3, 7, 10, 12, 7, 5, 2][n / 2];
                        let bass = hz(f32::from(chord[0] + walk - 12));
                        self.add(Voice::new(Tone::Upright, bass, 0.323, -0.11, wait, 0.58));
                    }
                    if matches!(n, 0 | 5 | 11) {
                        for i in 1..4 {
                            self.add(Voice::new(Tone::Keys, pitch(i), 0.048, -0.40, swing, 0.84));
                        }
                    }
                    if matches!(n, 1 | 3 | 6 | 9 | 12) {
                        let i = match n {
                            1 | 12 => 1,
                            3 | 9 => 2,
                            _ => 3,
                        };
                        let duration = if matches!(n, 3 | 12) { 0.72 } else { 0.33 };
                        let hz = if pitch(i) < 240.0 { pitch(i) * 2.0 } else { pitch(i) };
                        self.add(Voice::new(Tone::Brass, hz, 0.268, 0.23, swing, duration));
                    }
                    if matches!(n % 8, 0 | 2 | 3 | 4 | 6 | 7) {
                        let gain = if n % 4 == 2 { 0.082 } else { 0.046 };
                        self.add(Voice::new(Tone::Brush, 3410.0, gain, -0.22, swing, 0.3));
                    }
                }
                SoundStyle::Chiptune => {
                    let eighth = step as f32;
                    if !matches!(n, 2 | 7 | 10 | 12) {
                        let kick = matches!(n, 0 | 4 | 8 | 11 | 14);
                        let ratio = match n {
                            3 | 9 | 15 => 1.0,
                            6 | 13 => 0.75,
                            _ => 0.5,
                        };
                        let length = if matches!(n, 1 | 6 | 9 | 11) { 1.72 } else { 0.93 };
                        let bass = Patch::Bass { kick, low: 0.0, band: 0.0 };
                        self.add(Voice::new(Tone::Sid(bass), pitch(0) * ratio, 0.178, 0.0, wait, eighth * length));
                    }
                    if matches!(n, 0 | 3 | 5 | 8 | 10 | 13 | 15) {
                        let degrees = if n < 8 { [0, 3, 1] } else { [2, 1, 3] };
                        let table = degrees.map(|i| {
                            let interval = chord[i] - chord[0];
                            let interval = if interval > 12 { interval - 12 } else { interval };
                            2.0f32.powf(f32::from(interval) / 12.0)
                        });
                        let length = if matches!(n, 0 | 5 | 8 | 13) { 1.83 } else { 0.87 };
                        let arp = Tone::Sid(Patch::Arp(table));
                        self.add(Voice::new(arp, pitch(0) * 2.0, 0.061, pan * 0.4, wait, eighth * length));
                    }
                    let snare = n % 4 == 2;
                    if snare || n % 2 == 1 {
                        let drum = Patch::Noise { snare, bits: 0x5a93b7 };
                        let gain = if snare { 0.125 } else { 0.036 + self.load.cpu * 0.043 };
                        self.add(Voice::new(Tone::Sid(drum), 183.0, gain, -pan * 0.3, wait, 0.18));
                    }
                }
                SoundStyle::Marimba => {
                    if matches!(n, 0 | 3 | 6 | 8 | 11 | 14) {
                        let root = if n % 8 == 0 { 96.0 } else { 182.0 };
                        self.add(Voice::new(Tone::HandDrum, root, 0.15, -pan * 0.6, wait, 0.4));
                    }
                    if matches!(n, 0 | 3 | 6 | 8 | 10 | 13) {
                        let i = if matches!(n, 0 | 8 | 10) { 0 } else { 1 };
                        self.add(Voice::new(Tone::Marimba, pitch(i), 0.30, -0.53, wait, 0.64));
                    }
                    if matches!(n, 1 | 2 | 4 | 7 | 9 | 11 | 12 | 15) {
                        let i = if matches!(n, 2 | 9 | 12) { 2 } else { 3 };
                        let off = wait + (step * RATE as f64 * 0.5) as usize;
                        self.add(Voice::new(Tone::Marimba, pitch(i) * 2.0, 0.196, 0.56, off, 0.43));
                        if matches!(n, 4 | 11) {
                            self.add(Voice::new(Tone::Marimba, pitch(2), 0.16, -0.08, wait, 0.38));
                        }
                    }
                }
                SoundStyle::Reggae => {
                    let upbeat = n % 2 == 1;
                    let shake = if upbeat { 0.026 } else { 0.014 };
                    self.add(Voice::new(Tone::Shaker, 6730.0, shake, -pan, wait, 0.12));
                    let pickup = wait + (step * RATE as f64 * 0.55).round() as usize;
                    if matches!(n, 2 | 6 | 10 | 14) {
                        self.add(Voice::new(Tone::Shaker, 7610.0, 0.012, pan, pickup, 0.09));
                    }
                    // Leave gaps between the two steelpan phrases for the agents' replies.
                    let melody = match n {
                        0 | 9 => Some((1, 2.0)),
                        12 => Some((3, 2.0)),
                        3 | 10 => Some((2, 2.0)),
                        6 | 14 => Some((0, 4.0)),
                        _ => None,
                    };
                    if let Some((degree, octave)) = melody {
                        let hz = pitch(degree) * octave;
                        self.add(Voice::new(Tone::Steelpan, hz, 0.105, pan * 0.48, wait, 0.76));
                        if n == 3 || n == 12 {
                            self.add(Voice::new(Tone::Steelpan, hz, 0.069, -pan, pickup, 0.65));
                        }
                    }
                    if upbeat {
                        for i in 1..4 {
                            let pitch = pitch(i);
                            let hz = if pitch < 240.0 { pitch * 2.0 } else { pitch };
                            let delay = wait + RATE * (9 + 5 * i) / 1000;
                            self.add(Voice::new(Tone::Chank, hz, 0.125, 0.34, delay, 0.15));
                        }
                    }
                    let bubble = if upbeat { pitch(2) } else { pitch(1) };
                    self.add(Voice::new(Tone::Organ, bubble, 0.074, -0.45, pickup, 0.115));
                    // Kick and cross-stick share beat three. Leave the downbeat open.
                    if n % 8 == 4 {
                        self.add(Voice::new(Tone::Pedal, 55.0, 0.20, 0.0, wait, 0.54));
                        self.add(Voice::new(Tone::Rim, 510.0, 0.19, 0.2, wait, 0.20));
                    }
                    if matches!(n, 0 | 1 | 3 | 5 | 6 | 8 | 11 | 13 | 15) {
                        let ratio = match n {
                            3 | 13 => 1.5,
                            6 | 15 => 2.0,
                            _ => 1.0,
                        };
                        let length = if matches!(n, 0 | 5 | 15) { 0.24 } else { 0.53 };
                        self.add(Voice::new(Tone::Bass, pitch(0) * 0.5 * ratio, 0.235, 0.0, wait, length));
                    }
                }
                SoundStyle::Drive => {
                    if n.is_multiple_of(2) {
                        self.add(Voice::new(Tone::Kick, 54.0, 0.238, 0.0, wait, 0.39));
                        if n % 4 == 2 {
                            self.add(Voice::new(Tone::Clap, 1.0, 0.118, 0.15, wait, 0.28));
                        }
                    } else {
                        self.add(Voice::new(Tone::Hat, 7820.0, 0.061, pan, wait, 0.13));
                        let bass = if matches!(n, 7 | 13) { pitch(1) } else { pitch(0) };
                        self.add(Voice::new(Tone::SynthBass, bass, 0.186, 0.0, wait, 0.25));
                    }
                    if matches!(n, 2 | 5 | 10 | 14 | 15) {
                        let off = wait + (key.step() * RATE as f64) as usize;
                        self.add(Voice::new(Tone::Pulse, pitch(3) * 2.0, 0.089, -pan, off, 0.17));
                    }
                }
                SoundStyle::Epic => {
                    let movement = (beat / 16) % 4;
                    let pulse = step as f32;
                    let root = pitch(0);
                    let lift = movement as f32 / 3.0;
                    // Stagger the low ensemble and upper bows. Leave a breath before the drop.
                    if n != 15 || movement != 2 {
                        let strong = matches!(n, 0 | 3 | 6 | 8 | 11 | 14);
                        let bass = if matches!(n, 3 | 7 | 11) { pitch(1) } else { root * 2.0 };
                        let accent = if strong { 0.17 } else { 0.097 };
                        self.add(Voice::new(Tone::Spiccato, bass, accent, -0.44, wait, pulse * 1.15));
                        if movement >= 1 || strong {
                            let delay = (step * RATE as f64 * 0.5).round() as usize;
                            let answer = pitch(if n % 4 == 2 { 2 } else { 1 });
                            self.add(Voice::new(Tone::Spiccato, answer, 0.074 + 0.04 * lift, 0.56, wait + delay, pulse));
                        }
                    }
                    if matches!(n, 0 | 8) {
                        let weight = if n == 0 { 1.0 } else { 0.72 };
                        self.add(Voice::new(Tone::Kick, 49.0, 0.46 * weight, 0.0, wait, 0.8));
                        self.add(Voice::new(Tone::Swell, root * 0.5, 0.31 * weight, 0.0, wait, pulse * 7.0));
                        self.add(Voice::new(Tone::LowHorns, root, 0.245 * weight, -0.15, wait, pulse * (4.0 + lift)));
                        self.add(Voice::new(Tone::LowHorns, pitch(1) * 0.5, 0.18 * weight, 0.38, wait + RATE / 42, pulse * 3.6));
                        self.add(Voice::new(Tone::Strings, pitch(2), 0.145, -0.68, wait, pulse * 7.0));
                        if movement >= 2 {
                            self.add(Voice::new(Tone::Strings, pitch(3), 0.16, 0.74, wait, pulse * 7.7));
                        }
                    }
                    if matches!(n, 0 | 3 | 6 | 8 | 11) || (movement >= 1 && matches!(n, 10 | 14)) {
                        let hit = if n % 8 == 0 { 0.38 } else { 0.18 + 0.05 * lift };
                        self.add(Voice::new(Tone::WarDrum, 69.0, hit, 0.0, wait, 1.8));
                        self.add(Voice::new(Tone::WarDrum, 107.0, hit * 0.63, pan, wait + RATE / 55, 1.2));
                    }
                    if n == 12 {
                        self.add(Voice::new(Tone::Riser, root * 2.0, 0.11 + 0.17 * lift, -pan, wait, 4.0 * pulse));
                    }
                    if n == 5 || n == 13 {
                        self.add(Voice::new(Tone::Chime, pitch(3), 0.062, pan, wait, 2.6));
                    }
                }
                SoundStyle::Orbit if n.is_multiple_of(4) => {
                    let low = pitch([0, 1, 2, 1][n / 4]);
                    self.add(Voice::new(Tone::Swell, low * 0.5, 0.098, pan, wait, 3.4));
                    self.add(Voice::new(Tone::Strings, low, 0.224, -0.36, wait, 3.1));
                    self.add(Voice::new(Tone::Strings, pitch(3), 0.146, 0.46, wait, 3.0));
                }
                SoundStyle::Focus if matches!(n, 0 | 6 | 8 | 13) => {
                    let i = if n == 0 {
                        0
                    } else if n == 8 {
                        1
                    } else {
                        3
                    };
                    self.add(Voice::new(Tone::Felt, pitch(i), 0.216, pan * 0.5, wait, 3.4));
                    if n.is_multiple_of(8) {
                        let after = wait + RATE / 7;
                        self.add(Voice::new(Tone::Felt, pitch(2), 0.145, -pan, after, 3.1));
                    }
                }
                _ => {}
            }
        }
    }

    /// Makes the sound from `clock` on, for as long as `out` is.
    pub fn render(&mut self, clock: f64, score: Score, out: &mut [[f32; 2]]) {
        if self.chord.is_some_and(|(_, style, _)| style != score.style) {
            let mut next = Self::new();
            next.gain = self.gain;
            next.pads = self.pads;
            next.load = self.load;
            next.upcoming = std::mem::take(&mut self.upcoming);
            // Keep at most two mixes alive, even when cycling quickly through the menu.
            let fade = self.fade.take().filter(|fade| fade.elapsed < CROSSFADE / 2);
            let previous = std::mem::replace(self, next);
            self.fade = Some(fade.unwrap_or_else(|| Fade { previous: Box::new(previous), elapsed: 0 }));
        }
        let (load, working, waiting, gain) = (score.load, score.working, score.waiting, score.gain);
        self.render_style(clock, score, out);
        if let Some(fade) = &mut self.fade {
            let (mood, style, _) = fade.previous.chord.unwrap();
            let mut tail = [[0.0; 2]; BLOCK];
            for (i, block) in out.chunks_mut(BLOCK).enumerate() {
                // Stop the outgoing rhythm before its delay and reverb have finished ringing.
                let working = if fade.elapsed < RATE * 3 / 4 { working } else { 0 };
                let old = Score { mood, style, load, notes: vec![], working, waiting, gain };
                fade.previous.render_style(clock + (i * BLOCK) as f64 / RATE as f64, old, &mut tail[..block.len()]);
                for (frame, old) in block.iter_mut().zip(tail) {
                    let progress = fade.elapsed as f32 / CROSSFADE as f32;
                    let (new_gain, old_gain) = (progress * TAU * 0.25).sin_cos();
                    for ch in 0..2 {
                        frame[ch] = (frame[ch] * new_gain + old[ch] * old_gain).clamp(-1.0, 1.0);
                    }
                    fade.elapsed += 1;
                    if fade.elapsed == CROSSFADE {
                        self.fade = None;
                        return;
                    }
                }
            }
        }
    }

    fn render_style(&mut self, clock: f64, score: Score, out: &mut [[f32; 2]]) {
        self.change_chord(score.mood, score.style, clock);
        let target = if score.style == SoundStyle::Classic { Load::default() } else { score.load };
        let follow = 1.0 - (-(out.len() as f32) * DT / 0.8).exp();
        self.load.cpu += (target.cpu - self.load.cpu) * follow;
        self.load.memory += (target.memory - self.load.memory) * follow;
        self.load.disk += (target.disk - self.load.disk) * follow;
        let end = clock + out.len() as f64 / RATE as f64;
        self.sequence(clock, end, &score);
        // Skip notes predating audio start.
        self.upcoming.extend(score.notes.into_iter().filter(|note| note.at > clock - MAX_LATE));
        let crowd = 1.0 / (score.working.clamp(1, 10) as f32).powf(0.3);
        let (due, later) = std::mem::take(&mut self.upcoming).into_iter().partition(|note| note.at < end);
        self.upcoming = later;
        let mut due: Vec<Note> = due;
        arrange(&mut due, score.style);
        for note in due {
            let wait = ((note.at - clock).max(0.0) * RATE as f64) as usize;
            let (gain, seconds) = match note.touch {
                Touch::Look => (0.13, 2.0),
                Touch::Edit => (0.13 + 0.12 * note.weight, 1.8),
                Touch::Run => (0.22, 1.0),
                Touch::Write => (0.10, 1.4),
                Touch::Think => (0.09, 1.6),
                Touch::Start => (0.16, 1.8),
                Touch::Ask => (0.20, 2.6),
                Touch::Done => (0.18 * note.weight.max(0.4), 3.2),
                Touch::Fail => (0.17 * note.weight.max(0.4), 1.4),
            };
            let is_alert = matches!(note.touch, Touch::Ask | Touch::Fail);
            let gain = if is_alert || note.touch == Touch::Done { gain } else { gain * crowd };
            // A short attack identifies the action even when the backing track uses the same instrument.
            // Classic already gives each tool its own sound.
            let attack = match note.touch {
                Touch::Think => Some((Tone::Keys, note.hz * 2.0, 0.65, 0.28)),
                _ if score.style == SoundStyle::Classic => None,
                Touch::Look => Some((Tone::Note(Touch::Look), note.hz, 0.52, 0.20)),
                Touch::Edit => Some((Tone::Note(Touch::Edit), note.hz * 2.0, 0.44, 0.16)),
                Touch::Run => Some((Tone::Rim, note.hz * 2.0, 0.46, 0.14)),
                _ => None,
            };
            if let Some((tone, pitch, level, length)) = attack {
                self.add(Voice::new(tone, pitch, gain * level, note.pan, wait, length));
            }
            if score.style == SoundStyle::Orbit
                && note.touch == Touch::Done
                && self.last_swell.is_none_or(|last| note.at - last > 1.75)
            {
                self.last_swell = Some(note.at);
                let root = score.mood.key_for(score.style).chord_at(note.at)[0];
                self.add(Voice::new(Tone::Swell, hz(f32::from(root)) * 0.5, 0.18, 0.0, wait, 3.5));
            }
            let (tone, pitch, level) = match score.style {
                SoundStyle::Focus if !is_alert => {
                    (Tone::Felt, if note.hz > 520.0 { note.hz * 0.5 } else { note.hz }, 0.86)
                }
                SoundStyle::Focus => (Tone::Note(note.touch), note.hz, 0.55),
                SoundStyle::Drive if !is_alert => (Tone::Pulse, note.hz, 0.57),
                SoundStyle::Jazz if !is_alert => (Tone::Keys, note.hz, 0.52),
                SoundStyle::Chiptune if !is_alert => (Tone::Sid(Patch::Lead), note.hz, 0.46),
                SoundStyle::Marimba if note.touch == Touch::Run => (Tone::HandDrum, 155.0, 0.72),
                SoundStyle::Marimba if !is_alert => (Tone::Marimba, note.hz, 0.83),
                SoundStyle::Erhu if note.touch == Touch::Run => (Tone::Chime, note.hz, 0.24),
                SoundStyle::Erhu if note.touch == Touch::Edit => (Tone::Pipa, note.hz, 0.68),
                SoundStyle::Erhu if !is_alert => {
                    (Tone::Guzheng, if note.hz >= 235.0 { note.hz * 0.5 } else { note.hz }, 0.76)
                }
                SoundStyle::Reggae if matches!(note.touch, Touch::Edit | Touch::Look) => {
                    (Tone::Steelpan, if note.hz < 350.0 { note.hz * 2.0 } else { note.hz }, 0.46)
                }
                SoundStyle::Reggae if !is_alert => (Tone::Organ, note.hz, 0.49),
                SoundStyle::Epic if note.touch == Touch::Run => (Tone::HandDrum, note.hz, 0.9),
                SoundStyle::Epic if !is_alert => (Tone::Chime, note.hz, 0.68),
                SoundStyle::Orbit if note.touch == Touch::Run => (Tone::Swell, note.hz * 0.5, 0.76),
                SoundStyle::Orbit if !is_alert => {
                    let hz = if note.hz > 540.0 { note.hz * 0.5 } else { note.hz };
                    (Tone::Strings, hz, 0.83)
                }
                SoundStyle::Classic if note.touch == Touch::Run => (Tone::HandDrum, 101.0, 1.32),
                _ => (Tone::Note(note.touch), note.hz, 1.0),
            };
            self.add(Voice::new(tone, pitch, gain * level, note.pan, wait, seconds));
        }

        let pads = match (score.working, score.waiting) {
            (0, 0) => 0.0,
            (0, _) => 0.3,
            (working, _) => 0.56 + 0.44 * (1.0 - (-(working as f32) / 7.0).exp()),
        };
        let target_gain = score.gain
            * match score.style {
                SoundStyle::Orbit => 0.61,
                SoundStyle::Epic => 0.82,
                SoundStyle::Focus => 1.17,
                SoundStyle::Drive => 0.91,
                SoundStyle::Reggae => 0.72,
                SoundStyle::Jazz => 0.94,
                SoundStyle::Chiptune => 0.89,
                SoundStyle::Marimba => 1.0,
                SoundStyle::Erhu => 0.68,
                SoundStyle::Classic => 1.29,
            };
        let mut loudest = 0.0f32;
        for frame in out {
            self.pads += (pads - self.pads) * DT / 1.6;
            let hurry = if target_gain < self.gain {
                0.05
            } else if score.style == SoundStyle::Epic {
                0.085
            } else {
                0.7
            };
            self.gain += (target_gain - self.gain) * DT / hurry;
            let (mut left, mut right, mut wet_left, mut wet_right) = (0.0, 0.0, 0.0, 0.0);
            for voice in &mut self.voices {
                if voice.wait > 0 {
                    voice.wait -= 1;
                    continue;
                }
                if voice.age >= voice.life {
                    continue;
                }
                let mut sound = voice.next();
                if matches!(voice.tone, Tone::Pad(_)) {
                    sound *= self.pads;
                }
                let (l, r) = (sound * voice.left, sound * voice.right);
                left += l;
                right += r;
                wet_left += l * voice.wet;
                wet_right += r * voice.wet;
            }
            let (echo_left, echo_right) = self.echo.next(wet_left, wet_right);
            let (hall_left, hall_right) = self.hall.next(wet_left + echo_left * 0.5, wet_right + echo_right * 0.5);
            let side = (left - right) * 0.24 * self.load.memory;
            let echoes = 0.45 + 0.35 * self.load.disk;
            let mix = |dry: f32, echo: f32, hall: f32| (dry + echo * echoes + hall * 0.55) * 1.5;
            *frame = [
                (mix(left + side, echo_left, hall_left) * self.gain).tanh(),
                (mix(right - side, echo_right, hall_right) * self.gain).tanh(),
            ];
            loudest = loudest.max(frame[0].abs()).max(frame[1].abs());
        }
        self.voices.retain(|voice| voice.age < voice.life && voice.release.is_none_or(|end| voice.age < end));
        self.level += (loudest - self.level) * if loudest > self.level { 0.5 } else { 0.06 };
    }
}

// ---------------------------------------------------------------------------
// Player
// ---------------------------------------------------------------------------

/// What to tell the user when [`Player::has_failed`].
pub const NO_PLAYER: &str = if cfg!(target_os = "linux") {
    "No program here can play the music. Install PipeWire’s pw-cat, or ffplay."
} else {
    "The music cannot play. Check that this computer has a sound output."
};

#[cfg(not(any(target_os = "macos", windows)))]
struct PlayerSpec {
    program: &'static str,
    args: &'static [&'static str],
}

/// Programs that play 48 kHz stereo `s16le` from their input.
#[cfg(not(any(target_os = "macos", windows)))]
const PLAYERS: &[PlayerSpec] = &[
    #[cfg(target_os = "linux")]
    PlayerSpec {
        program: "pw-cat",
        args: &["--playback", "--raw", "--format=s16", "--rate=48000", "--channels=2", "--latency=60ms", "-"],
    },
    #[cfg(target_os = "linux")]
    PlayerSpec {
        program: "pacat",
        args: &["--playback", "--raw", "--format=s16le", "--rate=48000", "--channels=2", "--latency-msec=60"],
    },
    #[cfg(target_os = "linux")]
    PlayerSpec { program: "aplay", args: &["-q", "-t", "raw", "-f", "S16_LE", "-r", "48000", "-c", "2"] },
    PlayerSpec {
        program: "ffplay",
        args: &[
            "-nodisp",
            "-loglevel",
            "quiet",
            "-fflags",
            "nobuffer",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ch_layout",
            "stereo",
            "-i",
            "pipe:0",
        ],
    },
    #[cfg(unix)]
    PlayerSpec {
        program: "play",
        args: &["-q", "-t", "raw", "-e", "signed-integer", "-b", "16", "-r", "48000", "-c", "2", "-"],
    },
];

/// Dropping the handle tells the audio thread to fade out.
pub struct Player {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
}

impl Player {
    pub fn start(band: Arc<Band>) -> Self {
        Self::spawn("hexu-ui-band", move |stop| {
            let played = play(stop, |pipe| stream(&band, stop, pipe));
            band.set_level(0.0);
            played
        })
    }

    fn spawn(name: &str, run: impl FnOnce(&AtomicBool) -> bool + Send + 'static) -> Self {
        let (stop, failed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (stopped, has_failed) = (Arc::clone(&stop), Arc::clone(&failed));
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            if !run(&stopped) {
                has_failed.store(true, Ordering::Relaxed);
            }
        });
        if let Err(err) = spawned {
            log::warn!("could not start {name}: {err}");
            failed.store(true, Ordering::Relaxed);
        }
        Self { stop, failed }
    }

    /// A player that found nothing to play with.
    #[cfg(test)]
    pub fn broken() -> Self {
        Self { stop: Arc::default(), failed: Arc::new(AtomicBool::new(true)) }
    }

    /// A silent test handle that spawns no audio thread and exposes its stop flag.
    #[cfg(test)]
    pub fn silent() -> (Self, Arc<AtomicBool>) {
        let stop = Arc::new(AtomicBool::new(false));
        (Self { stop: Arc::clone(&stop), failed: Arc::new(AtomicBool::new(false)) }, stop)
    }

    /// Whether nothing on this machine could play it.
    pub fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Plays until `stop`. Returns `false` when nothing here can play.
#[cfg(any(target_os = "macos", windows))]
fn play(stop: &AtomicBool, mut stream: impl FnMut(&mut dyn Write) -> std::io::Result<()>) -> bool {
    while !stop.load(Ordering::Relaxed) {
        let began = Instant::now();
        let result = crate::sound_device::Speaker::open().and_then(|mut speaker| stream(&mut speaker));
        let Err(err) = result else { return true };
        log::warn!("the sound output stopped: {err}");
        // One that did play lost its device, so the next default device gets a try.
        if began.elapsed() <= PLAYS {
            return false;
        }
    }
    true
}

/// Plays until `stop`. Returns `false` when nothing here can play.
#[cfg(not(any(target_os = "macos", windows)))]
fn play(stop: &AtomicBool, mut stream: impl FnMut(&mut dyn Write) -> std::io::Result<()>) -> bool {
    let mut next = 0;
    while let Some(spec) = PLAYERS.get(next) {
        if stop.load(Ordering::Relaxed) {
            return true;
        }
        next += 1;
        let spawned = Command::new(spec.program)
            .args(spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => {
                log::debug!("{}: {err}", spec.program);
                continue;
            }
        };
        let began = Instant::now();
        let result = child.stdin.take().map(|mut pipe| stream(&mut pipe));
        end(&mut child);
        match result {
            Some(Ok(())) => return true,
            Some(Err(err)) => log::warn!("{} stopped: {err}", spec.program),
            None => {}
        }
        // One that did play lost its device, so all of them get another try.
        if began.elapsed() > PLAYS {
            next = 0;
        }
    }
    false
}

/// Waits for a player to play what it has, but not for long.
#[cfg(not(any(target_os = "macos", windows)))]
fn end(child: &mut Child) {
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn write_block(pipe: &mut dyn Write, frames: &[[f32; 2]; BLOCK]) -> std::io::Result<()> {
    let mut bytes = [0; BLOCK * 4];
    for (sample, pair) in frames.iter().flatten().zip(bytes.chunks_exact_mut(2)) {
        pair.copy_from_slice(&((sample * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    pipe.write_all(&bytes)
}

fn stream(band: &Band, stop: &AtomicBool, pipe: &mut dyn Write) -> std::io::Result<()> {
    let mut synth = Synth::new();
    let mut clock = band.now();
    let mut frames = [[0.0f32; 2]; BLOCK];
    loop {
        let now = band.now();
        if now - clock > MAX_LATE {
            clock = now;
        }
        if clock - now > AHEAD {
            std::thread::sleep(Duration::from_secs_f64(clock - now - AHEAD));
        }
        let mut score = band.score_at(clock);
        let is_ending = stop.load(Ordering::Relaxed);
        if is_ending {
            score.gain = 0.0;
        }
        synth.render(clock, score, &mut frames);
        clock += BLOCK as f64 / RATE as f64;
        band.set_level(synth.level);
        write_block(pipe, &frames)?;
        if is_ending && synth.gain < 1e-3 {
            return pipe.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentStatus;

    const SECOND: usize = RATE / BLOCK;

    fn score(working: usize, gain: f32, notes: Vec<Note>) -> Score {
        Score {
            mood: Mood::Aurora,
            style: SoundStyle::default(),
            load: Load::default(),
            notes,
            working,
            waiting: 0,
            gain,
        }
    }

    /// The loudest sample of each second.
    fn peaks(synth: &mut Synth, from: f64, seconds: usize, mut next: impl FnMut(f64) -> Score) -> Vec<f32> {
        let mut frames = [[0.0; 2]; BLOCK];
        let mut clock = from;
        (0..seconds)
            .map(|_| {
                let mut peak = 0.0f32;
                for _ in 0..SECOND {
                    synth.render(clock, next(clock), &mut frames);
                    clock += BLOCK as f64 / RATE as f64;
                    peak = frames.iter().flatten().fold(peak, |peak, sample| peak.max(sample.abs()));
                }
                peak
            })
            .collect()
    }

    #[test]
    fn resources_modulate_each_new_style_only_while_working() {
        let full = Load { cpu: 1.0, memory: 1.0, disk: 1.0 };
        let play = |style, load, working| {
            let mut synth = Synth::new();
            let mut out = vec![[0.0; 2]; RATE * 2];
            for (i, block) in out.as_chunks_mut::<BLOCK>().0.iter_mut().enumerate() {
                let score = Score { style, load, ..score(working, 1.0, Vec::new()) };
                synth.render((i * BLOCK) as f64 / RATE as f64, score, block);
            }
            assert!(out.iter().flatten().all(|s| s.abs() < 1.0), "{style:?}");
            out
        };
        for style in SoundStyle::ALL {
            let plain = play(style, Load::default(), 1);
            let busy = play(style, full, 1);
            assert_eq!(plain == busy, style == SoundStyle::Classic, "{style:?}");
            assert!(busy.iter().flatten().any(|s| s.abs() > 0.01), "{style:?}");
            assert!(play(style, full, 0).iter().flatten().all(|s| s.abs() < 1e-4), "{style:?}");
        }
    }

    #[test]
    fn nobody_at_work_is_silence() {
        let mut synth = Synth::new();
        let quiet = peaks(&mut synth, 0.0, 4, |_| score(0, 1.0, Vec::new()));
        assert!(quiet.iter().all(|peak| *peak < 1e-4), "{quiet:?}");
        let working = peaks(&mut synth, 4.0, 6, |_| score(1, 1.0, Vec::new()));
        assert!(working[5] > 0.05, "{working:?}");
    }

    #[test]
    fn no_gain_is_silence() {
        let mut synth = Synth::new();
        peaks(&mut synth, 0.0, 5, |_| score(3, 1.0, Vec::new()));
        let hushed = peaks(&mut synth, 5.0, 2, |_| score(3, 0.0, Vec::new()));
        assert!(hushed[1] < 1e-3, "{hushed:?}");
    }

    #[test]
    fn reggae_uses_a_faster_grid_and_answers_edits_with_steelpan() {
        let style = SoundStyle::Reggae;
        let key = Mood::Aurora.key_for(style);
        assert_eq!(key.bpm, 96.0);
        assert_eq!(Mood::Aurora.key_for(SoundStyle::Focus).bpm, 72.0);
        let mut synth = Synth::new();
        let mut block = [[0.0; 2]; BLOCK];
        synth.render(0.0, Score { style, ..score(32, 1.0, Vec::new()) }, &mut block);
        for tone in [Tone::Steelpan, Tone::Shaker, Tone::Bass] {
            assert!(synth.voices.iter().any(|v| v.tone == tone));
        }
        let at = key.step();
        let edit = Note { at, touch: Touch::Edit, weight: 0.8, hz: 220.0, pan: 0.0 };
        synth.render(at, Score { style, ..score(32, 1.0, vec![edit]) }, &mut block);
        assert!(synth.voices.iter().any(|v| v.tone == Tone::Steelpan && v.hz == 440.0 && v.age == BLOCK));
        assert!(block.iter().flatten().all(|s| s.is_finite() && s.abs() < 1.0));
    }

    #[test]
    fn each_rhythm_section_uses_its_own_instruments() {
        for (style, instruments) in [
            (SoundStyle::Epic, [Tone::Chime, Tone::Swell, Tone::Pad(SoundStyle::Epic)]),
            (SoundStyle::Drive, [Tone::SynthBass, Tone::Kick, Tone::Clap]),
            (SoundStyle::Orbit, [Tone::Strings, Tone::Swell, Tone::Pad(SoundStyle::Orbit)]),
            (SoundStyle::Reggae, [Tone::Chank, Tone::Organ, Tone::Steelpan]),
            (SoundStyle::Jazz, [Tone::Brass, Tone::Upright, Tone::Brush]),
        ] {
            let mut synth = Synth::new();
            let mut part = score(32, 1.0, vec![]);
            part.style = style;
            synth.change_chord(part.mood, style, 0.0);
            synth.sequence(0.0, 3.0, &part);
            for instrument in instruments {
                assert!(synth.voices.iter().any(|v| v.tone == instrument), "{style:?} needs {instrument:?}");
            }
        }
    }

    #[test]
    fn epic_opens_with_drums_and_horns_and_builds_in_each_mood() {
        for mood in Mood::ALL {
            let style = SoundStyle::Epic;
            let part = Score { mood, style, ..score(1, 1.0, vec![]) };
            let key = mood.key_for(style);
            for movement in 0..4 {
                let mut synth = Synth::new();
                let at = movement as f64 * key.chord_secs();
                synth.sequence(at - 0.001, at + 0.001, &part);
                let has = |tone| synth.voices.iter().any(|v| v.tone == tone);
                for tone in [Tone::LowHorns, Tone::WarDrum, Tone::Strings, Tone::Spiccato] {
                    assert!(has(tone), "{mood:?} missing {tone:?} at {movement}");
                }
                let strings = synth.voices.iter().filter(|v| v.tone == Tone::Strings).count();
                assert_eq!(strings, if movement >= 2 { 2 } else { 1 });
                let kick = synth.voices.iter().find(|v| v.tone == Tone::Kick).unwrap();
                assert!((kick.left - kick.right).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn thinking_and_tools_have_audible_attacks_in_every_style() {
        for style in SoundStyle::ALL {
            let key = Mood::Aurora.key_for(style);
            for (touch, hz) in [
                (Touch::Think, key.degree(-5)),
                (Touch::Look, key.degree(5)),
                (Touch::Edit, key.degree(0)),
                (Touch::Run, hz(f32::from(key.chord_at(0.0)[0]) + 12.0)),
            ] {
                // Isolate the note from the backing track and the player's initial fade-in.
                let mut synth = Synth::new();
                synth.gain = 1.0;
                let note = Note { at: 0.0, touch, weight: 0.0, hz, pan: 0.0 };
                let mut out = vec![[0.0; 2]; RATE / 10];
                synth.render(0.0, Score { style, ..score(0, 1.0, vec![note]) }, &mut out);
                let energy = out.iter().flatten().map(|sample| sample * sample).sum::<f32>();
                let rms = (energy / (2 * out.len()) as f32).sqrt();
                assert!(rms > 0.01, "{style:?} {touch:?} starts too quietly ({rms})");
            }
        }
    }

    #[test]
    fn the_same_edit_uses_a_different_instrument_in_every_style() {
        let edit = Note { at: 0.0, touch: Touch::Edit, weight: 0.6, hz: 330.0, pan: 0.0 };
        let mut played = Vec::new();
        for style in SoundStyle::ALL {
            let mut synth = Synth::new();
            synth.render(0.0, Score { style, ..score(32, 1.0, vec![edit]) }, &mut [[0.0; 2]; BLOCK]);
            let tone = synth.voices.last().unwrap().tone;
            assert!(!played.contains(&tone), "{style:?} repeats {tone:?}");
            played.push(tone);
        }
    }

    #[test]
    fn erhu_answers_bowed_phrases_with_flute_and_plucked_strings() {
        let mut synth = Synth::new();
        let part = Score { style: SoundStyle::Erhu, ..score(50, 1.0, vec![]) };
        synth.sequence(0.0, 6.6, &part);
        let bow = synth.voices.iter().find(|v| matches!(v.tone, Tone::Erhu { .. })).unwrap();
        let flute = synth.voices.iter().find(|v| v.tone == Tone::Dizi).unwrap();
        assert!(flute.wait > bow.wait + bow.life);
        for tone in [Tone::Guzheng, Tone::Pipa] {
            assert!(synth.voices.iter().any(|v| v.tone == tone));
        }
        let mut synth = Synth::new();
        let loudest = peaks(&mut synth, 0.0, 9, |_| Score { style: SoundStyle::Erhu, ..score(50, 1.0, vec![]) });
        assert!(loudest.iter().all(|p| (0.03..0.97).contains(p)), "{loudest:?}");
    }

    #[test]
    fn old_guqin_settings_select_the_erhu_ensemble() {
        assert_eq!(serde_json::from_str::<SoundStyle>(r#""Guqin""#).unwrap(), SoundStyle::Erhu);
    }

    #[test]
    fn style_changes_start_on_the_previous_sample_path_and_finish_after_two_seconds() {
        let mut control = Synth::new();
        let mut switched = Synth::new();
        let mut intro = vec![[0.0; 2]; RATE];
        for synth in [&mut control, &mut switched] {
            synth.render(0.0, Score { style: SoundStyle::Reggae, ..score(32, 1.0, vec![]) }, &mut intro);
        }
        let mut reference = [[0.0; 2]; BLOCK];
        control.render(1.0, Score { style: SoundStyle::Reggae, ..score(32, 1.0, vec![]) }, &mut reference);
        let erhu = || Score { style: SoundStyle::Erhu, ..score(32, 1.0, vec![]) };
        let mut out = vec![[0.0; 2]; CROSSFADE + BLOCK];
        switched.render(1.0, erhu(), &mut out[..BLOCK]);
        assert_eq!(out[0], reference[0]);
        assert!(switched.fade.is_some());
        switched.render(1.0 + BLOCK as f64 / RATE as f64, erhu(), &mut out[BLOCK..]);
        assert!(switched.fade.is_none());
        assert!(out.chunks(RATE / 8).all(|part| part.iter().flatten().any(|s| s.abs() > 0.001)));
    }

    #[test]
    fn cycling_styles_keeps_only_one_fading_mix() {
        let mut synth = Synth::new();
        for (i, style) in SoundStyle::ALL.into_iter().enumerate() {
            let mut out = [[0.0; 2]; BLOCK];
            synth.render(i as f64 * 0.01, Score { style, ..score(8, 1.0, vec![]) }, &mut out);
            if i > 0 {
                assert!(synth.fade.as_ref().unwrap().previous.fade.is_none());
            }
        }
    }

    #[test]
    fn chiptune_steps_one_oscillator_through_the_chord_and_voices_edits_separately() {
        let style = SoundStyle::Chiptune;
        let edit = Note { at: 0.0, touch: Touch::Edit, weight: 0.8, hz: 330.0, pan: 0.0 };
        let mut synth = Synth::new();
        let mut block = [[0.0; 2]; BLOCK];
        synth.render(0.0, Score { style, ..score(32, 1.0, vec![edit]) }, &mut block);
        assert!(synth.voices.iter().any(|v| v.tone == Tone::Sid(Patch::Lead) && v.hz == edit.hz));
        assert!(synth.voices.iter().any(|v| matches!(v.tone, Tone::Sid(Patch::Bass { kick: true, .. }))));
        let mut arps = synth.voices.iter().filter_map(|v| match v.tone {
            Tone::Sid(patch @ Patch::Arp(_)) => Some(patch),
            _ => None,
        });
        let mut arp = arps.next().unwrap();
        assert!(arps.next().is_none());
        let mut pitch = |age| arp.next(age, 0.25, 330.0, 0.0).0;
        let tick = RATE / 50;
        assert_eq!(pitch(tick - 1), 1.0);
        assert!(pitch(tick) > 1.0);
        assert!(pitch(2 * tick) > pitch(tick));
        assert_eq!(pitch(3 * tick), 1.0);
    }

    #[test]
    fn chiptune_stays_bounded_under_load_and_releases_when_work_stops() {
        for mood in [Mood::Aurora, Mood::Ember, Mood::Mono] {
            let mut synth = Synth::new();
            let style = SoundStyle::Chiptune;
            let step = mood.key_for(style).step();
            let mut at = 0.0;
            let busy = peaks(&mut synth, 0.0, 4, |clock| {
                let mut notes = Vec::new();
                if clock >= at {
                    for i in 0..50 {
                        notes.push(Note {
                            at,
                            touch: Touch::Edit,
                            weight: 1.0,
                            hz: hz(60.0 + (i % 12) as f32),
                            pan: 0.4,
                        });
                    }
                    at += step;
                }
                let load = Load { cpu: 1.0, memory: 1.0, disk: 1.0 };
                Score { mood, style, load, ..score(50, 1.0, notes) }
            });
            assert!(busy.iter().all(|peak| (0.05..0.97).contains(peak)), "{mood:?} {busy:?}");
            let quiet = peaks(&mut synth, 4.0, 5, |_| Score { mood, style, ..score(0, 1.0, vec![]) });
            assert!(quiet[4] < 0.001, "{mood:?} {quiet:?}");
        }
    }

    #[test]
    fn typing_cannot_crowd_out_thinking_and_tools() {
        let write = Note { at: 1.0, touch: Touch::Write, weight: 0.5, hz: 220.0, pan: 0.0 };
        let mut notes = vec![
            write,
            Note { hz: 330.0, ..write },
            Note { touch: Touch::Think, ..write },
            Note { touch: Touch::Run, ..write },
        ];
        arrange(&mut notes, SoundStyle::Focus);
        assert_eq!(notes.iter().map(|note| note.touch).collect::<Vec<_>>(), [Touch::Think, Touch::Run]);
    }

    #[test]
    fn fifty_simultaneous_edits_leave_room_for_a_question() {
        let edit = Note { at: 1.0, touch: Touch::Edit, weight: 0.25, hz: 220.0, pan: 0.0 };
        let mut burst = vec![edit; 50];
        burst[49].weight = 1.0;
        burst.push(Note { touch: Touch::Ask, hz: 440.0, ..edit });
        burst.push(Note { at: 1.25, ..edit });
        arrange(&mut burst, SoundStyle::Focus);
        assert_eq!(burst.len(), 3);
        assert_eq!(burst[0].touch, Touch::Ask);
        assert_eq!(burst[1].weight, 1.0);
        assert_eq!(burst[2].at, 1.25);
        let notes = (0..50).map(|i| Note { hz: 220.0 + i as f32, ..edit });
        for style in SoundStyle::ALL {
            let mut chord = notes.clone().collect();
            arrange(&mut chord, style);
            assert_eq!(chord.len(), if style == SoundStyle::Focus { 2 } else { 4 });
        }
    }

    #[test]
    fn fifty_agents_finishing_together_play_one_resolving_chord() {
        let band = Band::default();
        for i in 0..50 {
            band.seat(&i.to_string(), AgentStatus::Running);
        }
        for i in 0..50 {
            band.set_status(&i.to_string(), AgentStatus::Idle);
        }
        let mut notes = band.score().notes;
        assert_eq!(notes.len(), 200);
        // Replay a simultaneous finish even if the test crossed a beat boundary.
        for chord in notes.chunks_exact_mut(4) {
            for (i, note) in chord.iter_mut().enumerate() {
                note.at = i as f64 * 0.25;
            }
        }
        arrange(&mut notes, SoundStyle::Orbit);
        assert_eq!(notes.len(), 4);
        assert_eq!(band.tally().finished, 50);
    }

    #[test]
    fn a_full_band_does_not_clip() {
        let touches = [
            Touch::Look,
            Touch::Edit,
            Touch::Run,
            Touch::Write,
            Touch::Think,
            Touch::Start,
            Touch::Ask,
            Touch::Done,
            Touch::Fail,
        ];
        let mut synth = Synth::new();
        let mut count = 0;
        let loud = peaks(&mut synth, 0.0, 8, |clock| {
            count += 1;
            let notes = (count % 5 == 0).then(|| Note {
                at: clock,
                touch: touches[count / 5 % touches.len()],
                weight: 1.0,
                hz: 330.0,
                pan: 0.3,
            });
            score(12, 1.0, notes.into_iter().collect())
        });
        assert!(loud.iter().all(|peak| *peak < 0.97), "{loud:?}");
        assert!(synth.voices.len() <= MAX_VOICES);
    }

    #[test]
    fn the_band_reaches_the_sound() {
        let band = Band::default();
        band.set_status("a", AgentStatus::Running);
        let score = band.score();
        assert_eq!((score.working, score.notes.len()), (1, 2));
        assert!(band.score().notes.is_empty(), "each note comes once");
    }
}
