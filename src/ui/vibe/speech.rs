//! What the user says. The words stand large while the microphone is open, fly into the middle of the
//! record once the user has finished, and light it up when the message goes out.

use super::sky::{self, ink};
use super::{Colors, ON_VINYL};
use crate::dictation::DictationController;
use crate::motion;
use crate::theme::{ui_font, ui_px};
use crate::ui::widgets::frame_render_metrics;
use egui::emath::{Rot2, TSTransform};
use egui::epaint::TextShape;
use egui::{Align2, Color32, Galley, Painter, Pos2, Rect, Vec2, pos2, vec2};
use fastframe_fonts::Weight;
use std::f32::consts::PI;
use std::sync::Arc;

/// Seconds a word takes to the middle.
const FLIGHT: f64 = 0.68;
/// Seconds between the first and the last word that leaves, at most.
const SPREAD: f64 = 0.34;
/// How long the words stay when all of them came only once the user had finished.
const READ: f64 = 0.55;
/// The same for the last few, which follow the others.
const FOLLOW: f64 = 0.24;
/// Seconds the ring takes from the label to beyond the rim.
const RING: f64 = 0.95;
/// Seconds the groove of the agent stays lit once the ring has passed it.
const LIT: f32 = 1.4;
/// The glow of the label while the text is not final yet.
const WAITING: f32 = 0.34;

struct Word {
    text: String,
    /// In points, or 0 until it is measured.
    width: f32,
    /// Cached shaped galley while visible; cleared when scrolled off or font changes.
    galley: Option<Arc<Galley>>,
    born: f64,
    /// Its middle, which glides when the line gets longer.
    at: Option<Pos2>,
    /// Lines above the last few fade out.
    seen: f32,
}

struct Flight {
    text: String,
    from: Pos2,
    start: f64,
    /// Cached shaped galley carried over from `Word` or built once per flight font key.
    galley: Option<Arc<Galley>>,
}

#[derive(Default)]
pub(super) struct Speech {
    words: Vec<Word>,
    flights: Vec<Flight>,
    /// Which message of the microphone this is.
    message: u64,
    /// How many words of it have left, once the user has finished.
    left: Option<usize>,
    /// When the words leave that came late.
    leave_at: Option<f64>,
    is_open: bool,
    is_sent: bool,
    /// Nothing flies, since motion is off or there is no record.
    is_still: bool,
    size: f32,
    /// Key for cached word measurements and galleys: `(ui_px(size), ppp, atlas_gen)`.
    font_key: (u32, u32, u32),
    /// Key for cached flying word galleys: `(ui_px(size), ppp, atlas_gen)`.
    flight_font_key: (u32, u32, u32),
    /// How much the label glows, from 0 to 1.
    pub heat: f32,
    struck: Option<f64>,
    last: f64,
    #[cfg(test)]
    galley_hits: usize,
    #[cfg(test)]
    flight_galley_hits: usize,
}

/// Whether two words differ in no more than their marks and capitals.
fn is_same(a: &str, b: &str) -> bool {
    let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase);
    letters(a).eq(letters(b))
}

/// Where a word is after the part `t` of its way, how far it has turned, and what is left of the way.
/// It goes round with the record and faster towards the middle.
fn path(from: Pos2, center: Pos2, t: f32) -> (Pos2, f32, f32) {
    let left = 1.0 - t.powf(2.3);
    let turn = 1.75 * t.powf(1.7);
    (center + Rot2::from_angle(turn) * (from - center) * left, turn, left)
}

impl Speech {
    /// Takes what the microphone has heard so far, and moves everything on to `now`. Returns whether
    /// a message has just gone out.
    pub fn hear(&mut self, dictation: &DictationController, now: f64, is_still: bool) -> bool {
        self.is_still = is_still || !motion::is_on();
        self.is_open = dictation.is_recording() || dictation.is_transcribing();
        if self.message != dictation.messages {
            self.message = dictation.messages;
            self.words.clear();
            (self.left, self.leave_at) = (None, None);
        }
        if self.left.is_none() {
            if self.is_open {
                self.say(&dictation.partial_text, now);
            } else {
                self.words.clear();
            }
            if dictation.is_transcribing() {
                self.launch(now);
            }
        }
        self.step(now);
        self.struck == Some(now)
    }

    /// The text can change up to its first word while the user still speaks.
    fn say(&mut self, text: &str, now: f64) {
        let mut count = 0;
        for said in text.split_whitespace() {
            match self.words.get_mut(count) {
                Some(word) if word.text == said => {}
                Some(word) => {
                    if !is_same(&word.text, said) {
                        word.born = now;
                    }
                    word.text = said.to_owned();
                    word.width = 0.0;
                    word.galley = None;
                }
                None => self.words.push(Word {
                    text: said.to_owned(),
                    width: 0.0,
                    galley: None,
                    born: now,
                    at: None,
                    seen: 1.0,
                }),
            }
            count += 1;
        }
        self.words.truncate(count);
    }

    /// The user has finished, so what is on screen leaves.
    pub fn launch(&mut self, now: f64) {
        // Words that no frame has shown yet still have to be.
        let count = if self.words.iter().any(|word| word.at.is_some()) { self.words.len() } else { 0 };
        self.left = Some(self.left.unwrap_or(0) + count);
        self.leave_at = None;
        if self.is_still {
            self.words.clear();
            return;
        }
        let gap = (SPREAD / count.max(1) as f64).min(0.045);
        let mut start = now;
        let mut end: Option<Pos2> = None;
        let carry_galley = self.flight_font_key == self.font_key || self.flights.is_empty();
        if self.flights.is_empty() {
            self.flight_font_key = self.font_key;
        }
        for word in self.words.drain(..) {
            // A word of this very frame was not set yet, and leaves from beside the one before it.
            let half =
                if word.width > 0.0 { word.width } else { word.text.chars().count() as f32 * self.size * 0.6 } * 0.5;
            let beside = |end: Pos2| end + vec2(self.size * 0.28 + half, 0.0);
            let Some(from) = word.at.or(end.map(beside)).filter(|_| word.seen > 0.3) else { continue };
            end = Some(from + vec2(half, 0.0));
            let galley = carry_galley.then_some(word.galley).flatten();
            self.flights.push(Flight { text: word.text, from, start, galley });
            start += gap;
        }
    }

    /// The final text goes out. It can have words that were not there when the user finished.
    pub fn finish(&mut self, text: &str, now: f64) {
        let left = self.left.unwrap_or(0);
        self.left = Some(left);
        if self.is_still {
            self.words.clear();
            return;
        }
        let late = text.split_whitespace().skip(left).collect::<Vec<_>>().join(" ");
        // They come once the others have left their place.
        let now = self.flights.last().map_or(now, |flight| now.max(flight.start + 0.15));
        self.say(&late, now);
        let stay = if left > 0 { FOLLOW } else { READ + (0.02 * self.words.len() as f64).min(0.5) };
        self.leave_at = (!self.words.is_empty()).then_some(now + stay);
        self.is_sent = true;
    }

    /// Nothing goes out after all.
    pub fn drop_all(&mut self) {
        self.words.clear();
        self.flights.clear();
        self.leave_at = None;
        self.is_sent = false;
    }

    fn step(&mut self, now: f64) {
        let dt = (now - self.last).clamp(0.0, 0.1) as f32;
        self.last = now;
        if self.leave_at.is_some_and(|at| now >= at) {
            self.launch(now);
        }
        let before = self.flights.len();
        self.flights.retain(|flight| now - flight.start < FLIGHT);
        for _ in self.flights.len()..before {
            self.heat += (0.7 - self.heat).max(0.0) * 0.3;
        }
        if self.is_sent && self.flights.is_empty() && self.leave_at.is_none() {
            self.is_sent = false;
            (self.heat, self.struck) = (1.0, Some(now));
        }
        if self.struck.is_some_and(|at| now - at > RING + f64::from(LIT)) {
            self.struck = None;
        }
        let is_waiting = !self.is_still && self.is_open && self.left.is_some();
        let rest = if is_waiting { WAITING + 0.07 * (now * 5.0).sin() as f32 } else { 0.0 };
        self.heat = rest + (self.heat - rest) * (-dt * 2.1).exp();
        if self.heat < 0.004 {
            self.heat = 0.0;
        }
    }

    pub fn has_words(&self) -> bool {
        !self.words.is_empty()
    }

    pub fn is_flying(&self) -> bool {
        !self.flights.is_empty()
    }

    /// Whether the user has finished, and at least one word was on screen.
    pub fn has_left(&self) -> bool {
        self.left.is_some_and(|left| left > 0)
    }

    pub fn moves(&self) -> bool {
        self.heat > 0.0 || self.struck.is_some() || self.leave_at.is_some() || !self.flights.is_empty()
    }

    /// The radius and strength of the ring that runs out from the label.
    pub fn ring(&self, now: f64, label: f32, radius: f32) -> Option<(f32, f32)> {
        let gone = ((now - self.struck?) / RING) as f32;
        (gone < 1.0).then(|| {
            let far = 1.0 - (1.0 - gone).powi(2);
            (label + (radius * 1.12 - label) * far, (1.0 - gone).powf(1.2))
        })
    }

    /// How much a groove shines after the ring has passed it, from 0 to 1.
    pub fn lit(&self, now: f64, at: f32, label: f32, radius: f32) -> f32 {
        let Some(struck) = self.struck else { return 0.0 };
        let far = ((at - label) / (radius * 1.12 - label)).clamp(0.0, 1.0);
        let passed = RING as f32 * (1.0 - (1.0 - far).sqrt());
        let since = (now - struck) as f32 - passed;
        if since < 0.0 { 0.0 } else { (1.0 - since / LIT).max(0.0).powi(2) }
    }

    /// Sets the words in centred lines, with the last `rows` in sight.
    pub fn show(&mut self, painter: &Painter, area: Rect, size: f32, rows: usize, c: &Colors, dt: f32, now: f64) {
        let (ppp_bits, atlas_gen) = frame_render_metrics(painter.ctx());
        let font_key = (ui_px(size).to_bits(), ppp_bits, atlas_gen);
        if self.size != size || self.font_key != font_key {
            self.size = size;
            self.font_key = font_key;
            for word in &mut self.words {
                word.width = 0.0;
                word.galley = None;
            }
        }
        let font = ui_font(Weight::SemiBold, size);
        let space = size * 0.28;
        // The end and the width of each line.
        let mut lines: Vec<(usize, f32)> = Vec::new();
        let mut wide = 0.0;
        for (i, word) in self.words.iter_mut().enumerate() {
            if word.width == 0.0 {
                let galley = painter.layout_no_wrap(word.text.clone(), font.clone(), Color32::PLACEHOLDER);
                word.width = galley.size().x;
                word.galley = Some(galley);
            }
            if wide > 0.0 && wide + space + word.width > area.width() {
                lines.push((i, wide));
                wide = 0.0;
            }
            wide += word.width + if wide > 0.0 { space } else { 0.0 };
        }
        lines.push((self.words.len(), wide));
        let hidden = lines.len().saturating_sub(rows);
        let high = size * 1.26;
        let top = area.center().y - (lines.len() - hidden) as f32 * high * 0.5;
        let ease = if self.is_still { 1.0 } else { 1.0 - (-dt * 15.0).exp() };
        let mut start = 0;
        for (n, (end, wide)) in lines.into_iter().enumerate() {
            let y = top + (n as f32 - hidden as f32 + 0.5) * high;
            let mut x = area.center().x - wide * 0.5;
            // A new word comes in beside the one before it, which may still glide.
            let mut behind = Vec2::ZERO;
            for word in &mut self.words[start..end] {
                let target = pos2(x + word.width * 0.5, y);
                x += word.width + space;
                let at = word.at.get_or_insert(target + behind);
                *at += (target - *at) * ease;
                behind = *at - target;
                word.seen += (f32::from(n >= hidden) - word.seen) * ease;
                if word.seen < 0.02 {
                    word.galley = None;
                    continue;
                }
                // A new word rises into its place in the colour of the label.
                let age = if self.is_still { 1.0 } else { (now - word.born) as f32 };
                let come = (age / 0.18).clamp(0.0, 1.0);
                let color = c.text.lerp_to_gamma(c.accent, 0.9 * (1.0 - age / 0.7).clamp(0.0, 1.0));
                let galley = match &word.galley {
                    Some(cached) => {
                        #[cfg(test)]
                        {
                            self.galley_hits += 1;
                        }
                        Arc::clone(cached)
                    }
                    None => {
                        let built = painter.layout_no_wrap(word.text.clone(), font.clone(), Color32::PLACEHOLDER);
                        word.galley = Some(Arc::clone(&built));
                        built
                    }
                };
                let pos = *at - galley.size() * 0.5 + vec2(0.0, 9.0 * (1.0 - come).powi(2));
                painter.galley(pos, galley, color.gamma_multiply(come * word.seen));
            }
            start = end;
        }
    }

    /// The words on their way, above the record, which is its middle, its radius and that of its label.
    pub fn paint(&mut self, painter: &Painter, sky: &sky::Sky, record: (Pos2, f32, f32), c: &Colors, dark: bool, now: f64) {
        let (center, radius, label) = record;
        let Some(mut light) = sky.light() else { return };
        // The glow of the label also covers what is on it.
        if self.heat > 0.0 {
            light.glow(center, vec2(label, label) * (1.2 + self.heat), ink(true, c.label, 0.55 * self.heat));
        }
        let size = self.size.max(1.0);
        let (ppp_bits, atlas_gen) = frame_render_metrics(painter.ctx());
        let flight_key = (ui_px(size).to_bits(), ppp_bits, atlas_gen);
        if self.flight_font_key != flight_key {
            self.flight_font_key = flight_key;
            for flight in &mut self.flights {
                flight.galley = None;
            }
        }
        let font = ui_font(Weight::SemiBold, size);
        let mut words = Vec::with_capacity(self.flights.len());
        for flight in &mut self.flights {
            let t = ((now - flight.start) / FLIGHT).clamp(0.0, 1.0) as f32;
            let (at, turn, left) = path(flight.from, center, t);
            let galley = match &flight.galley {
                Some(cached) => {
                    #[cfg(test)]
                    {
                        self.flight_galley_hits += 1;
                    }
                    Arc::clone(cached)
                }
                None => {
                    let built = painter.layout_no_wrap(flight.text.clone(), font.clone(), Color32::PLACEHOLDER);
                    flight.galley = Some(Arc::clone(&built));
                    built
                }
            };
            let size = galley.size();
            // It swells before it goes, and is small when it arrives.
            let scale = (0.16 + 0.84 * left) * (1.0 + 0.1 * (PI * (t * 4.0).min(1.0)).sin());
            let speed = (t * 2.5).min(1.0);
            // The vinyl is dark in every theme.
            let on_vinyl = |at: Pos2| ((radius - (at - center).length()) / 24.0 + 0.5).clamp(0.0, 1.0);
            let is_dark = |at: Pos2| dark || on_vinyl(at) > 0.5;
            let tail = (0..=10).map(|k| {
                let behind = k as f32 / 10.0;
                let (at, ..) = path(flight.from, center, (t - 0.3 * behind * speed).max(0.0));
                let half = (3.0 + size.y * 0.42 * scale) * (1.0 - 0.8 * behind);
                (at, half, ink(is_dark(at), c.label, 0.75 * speed * (1.0 - behind).powi(2)))
            });
            light.ribbon(tail);
            light.glow(at, vec2(size.x * 0.75 + 14.0, size.y * 1.1) * scale, ink(is_dark(at), c.label, 0.5 * speed));
            let bright = c.label.lerp_to_gamma(ON_VINYL, 0.6);
            let color = c.text.lerp_to_gamma(bright, if dark { speed } else { on_vinyl(at) });
            let mut text = TextShape::new((-size * 0.5).to_pos2(), galley, color)
                .with_override_text_color(color)
                .with_angle_and_anchor(turn, Align2::CENTER_CENTER);
            text.transform(TSTransform::new(at.to_vec2(), scale));
            words.push(text.with_opacity_factor(((1.0 - t) * 9.0).min(1.0)));
        }
        light.paint(painter);
        for text in words {
            painter.add(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Pos2 = pos2(640.0, 300.0);

    /// Puts the words where a frame would.
    fn settle(speech: &mut Speech) {
        for (i, word) in speech.words.iter_mut().enumerate() {
            word.at = Some(pos2(500.0 + 40.0 * i as f32, 700.0));
        }
    }

    fn run(speech: &mut Speech, from: f64, to: f64) {
        let mut now = from;
        while now < to {
            speech.step(now);
            now += 1.0 / 60.0;
        }
    }

    #[test]
    fn words_that_are_heard_again_stay_and_changed_ones_come_anew() {
        let mut speech = Speech::default();
        speech.say("and so my fellow", 1.0);
        speech.say("And so, my friend is here", 2.0);
        let born: Vec<f64> = speech.words.iter().map(|word| word.born).collect();
        assert_eq!(born, [1.0, 1.0, 1.0, 2.0, 2.0, 2.0]);
        assert_eq!(speech.words[1].text, "so,");
        speech.say("And so", 3.0);
        assert_eq!(speech.words.len(), 2);
    }

    #[test]
    fn the_pulse_waits_for_the_last_word_and_the_final_text() {
        let mut speech = Speech::default();
        speech.say("fix the build", 1.0);
        settle(&mut speech);
        speech.launch(1.0);
        assert_eq!((speech.flights.len(), speech.left), (3, Some(3)));
        run(&mut speech, 1.0, 3.0);
        assert!(speech.flights.is_empty() && speech.struck.is_none(), "the text is not final yet");
        speech.finish("Fix the build and test", 3.0);
        let late: Vec<&str> = speech.words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(late, ["and", "test"], "only what did not fly yet");
        settle(&mut speech);
        run(&mut speech, 3.0, 3.0 + FOLLOW - 0.05);
        assert!(speech.struck.is_none() && speech.has_words());
        run(&mut speech, 3.0 + FOLLOW, 5.0);
        let struck = speech.struck.expect("everything has arrived");
        assert!(struck > 3.0 + FOLLOW + FLIGHT && struck < 4.5);
        run(&mut speech, 5.0, 9.0);
        assert!(!speech.moves() && speech.heat == 0.0, "then it is still again");
    }

    #[test]
    fn a_text_that_came_only_at_the_end_is_shown_before_it_flies() {
        let mut speech = Speech::default();
        speech.launch(1.0);
        speech.finish("Run the tests", 2.0);
        assert!(speech.has_words() && speech.flights.is_empty());
        settle(&mut speech);
        run(&mut speech, 2.0, 2.0 + READ + 0.1);
        assert_eq!(speech.flights.len(), 3);
    }

    #[test]
    fn a_word_that_came_as_the_user_finished_leaves_from_beside_the_others() {
        let mut speech = Speech { size: 30.0, ..Speech::default() };
        speech.say("fix the", 1.0);
        settle(&mut speech);
        speech.say("fix the build", 1.1);
        speech.launch(1.1);
        let from: Vec<Pos2> = speech.flights.iter().map(|flight| flight.from).collect();
        assert_eq!(from.len(), 3);
        assert!(from[2].x > from[1].x + 20.0 && from[2].y == from[1].y);
    }

    #[test]
    fn nothing_flies_or_glows_after_a_cancel_or_without_motion() {
        let mut speech = Speech::default();
        speech.say("never mind", 1.0);
        settle(&mut speech);
        speech.launch(1.0);
        speech.drop_all();
        run(&mut speech, 1.0, 3.0);
        assert!(!speech.moves());

        let mut speech = Speech { is_still: true, ..Speech::default() };
        speech.say("fix the build", 1.0);
        settle(&mut speech);
        speech.launch(1.0);
        speech.finish("Fix the build now", 1.2);
        run(&mut speech, 1.2, 1.5);
        assert!(!speech.moves() && !speech.has_words());
    }

    #[test]
    fn a_word_starts_where_it_stood_and_ends_in_the_middle() {
        let from = pos2(400.0, 720.0);
        assert_eq!(path(from, HOME, 0.0).0, from);
        assert!((path(from, HOME, 1.0).0 - HOME).length() < 0.1);
        let mut before = f32::INFINITY;
        for i in 0..=20 {
            let far = (path(from, HOME, i as f32 / 20.0).0 - HOME).length();
            assert!(far <= before + 0.01);
            before = far;
        }
    }

    #[test]
    fn the_ring_lights_a_groove_as_it_passes() {
        let speech = Speech { struck: Some(10.0), ..Speech::default() };
        let (label, radius, groove) = (60.0, 300.0, 200.0);
        assert_eq!(speech.lit(10.0, groove, label, radius), 0.0);
        let mut now = 10.0;
        while speech.ring(now, label, radius).unwrap().0 < groove {
            now += 0.01;
        }
        assert!(speech.lit(now + 0.02, groove, label, radius) > 0.9);
        assert_eq!(speech.lit(now + 2.0, groove, label, radius), 0.0);
        assert!(speech.ring(11.0, label, radius).is_none());
    }

    #[test]
    fn word_galley_cache_hits_and_evicts_hidden_lines() {
        let ctx = egui::Context::default();
        let mut speech = Speech::default();
        speech.say("one two three four five six seven eight nine ten", 1.0);
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let c = Colors::new(crate::band::Mood::Aurora, &p);
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(120.0, 120.0));
        let mut run_frame = |size: f32, now: f64, dt: f32| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                speech.show(ui.painter(), area, size, 1, &c, dt, now);
            });
            out.textures_delta.clear();
        };
        // First frame measures words and caches galleys for visible words.
        run_frame(24.0, 1.0, 0.016);
        let hits_after_first = speech.galley_hits;
        assert!(hits_after_first > 0);
        // Second frame hits cached galleys without rebuilding.
        run_frame(24.0, 1.1, 0.016);
        assert!(speech.galley_hits > hits_after_first);
        // After hidden lines fade out, their galleys are dropped while visible lines keep theirs.
        for i in 0..40 {
            run_frame(24.0, 1.2 + f64::from(i) * 0.05, 0.05);
        }
        assert!(speech.words.iter().any(|w| w.galley.is_none()), "offscreen words should evict galleys");
        assert!(speech.words.iter().any(|w| w.galley.is_some()), "visible words should retain galleys");
        // Changing font size invalidates and re-measures cleanly.
        let before_resize = speech.galley_hits;
        run_frame(28.0, 4.0, 0.016);
        assert!(speech.galley_hits > before_resize);
    }

    #[test]
    fn flying_word_galley_cache_reuses_word_galleys_and_invalidates_on_resize() {
        let ctx = egui::Context::default();
        let mut sky = sky::Sky::default();
        let mut speech = Speech::default();
        speech.say("fix the build", 1.0);
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let c = Colors::new(crate::band::Mood::Aurora, &p);
        let area = Rect::from_min_size(pos2(200.0, 620.0), vec2(400.0, 120.0));
        let record_geom = (pos2(640.0, 320.0), 240.0, 48.0);
        let mut run_show = |size: f32, now: f64| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let rec = sky::Record {
                    center: record_geom.0,
                    radius: record_geom.1,
                    label: record_geom.2,
                    large: true,
                    edge: c.label,
                    text: c.text,
                    mood: c.mood,
                    dark: p.dark,
                    heat: 0.0,
                    ring: None,
                };
                sky.paint(ui.painter(), rec, &[], now, 0.0);
                speech.show(ui.painter(), area, size, 2, &c, 0.016, now);
            });
            out.textures_delta.clear();
        };
        let mut run_paint = |now: f64| {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                speech.paint(ui.painter(), &sky, record_geom, &c, p.dark, now);
            });
            out.textures_delta.clear();
        };

        run_show(24.0, 1.0);
        speech.launch(1.1);
        assert_eq!(speech.flights.len(), 3);
        // Carried-over word galleys hit immediately on the first flight frame.
        run_paint(1.15);
        assert_eq!(speech.flight_galley_hits, 3);
        run_paint(1.20);
        assert_eq!(speech.flight_galley_hits, 6);
        // Changing font size invalidates flight galleys, rebuilds once, then hits again.
        speech.size = 28.0;
        run_paint(1.25);
        assert_eq!(speech.flight_galley_hits, 6);
        run_paint(1.30);
        assert_eq!(speech.flight_galley_hits, 9);
    }
}
