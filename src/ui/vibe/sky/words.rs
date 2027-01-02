//! Retiring captions and live agent events recede along the sides of the record.

use super::{Groove, Record, Touch};
use crate::theme::ui_font;
use crate::ui::vibe::{head, tail};
use crate::ui::widgets::frame_render_metrics;
use egui::{Align2, Color32, Galley, Painter, Vec2, emath::TSTransform, epaint::TextShape, vec2};
use fastframe_fonts::Weight;
use std::collections::VecDeque;
use std::sync::Arc;

const LIFE: f64 = 3.0;

#[derive(Default)]
pub(super) struct Trails {
    flights: VecDeque<Flight>,
    caption: Option<String>,
    right: bool,
    #[cfg(test)]
    galley_hits: usize,
}

type GalleyKey = (u32, u32, u32, Color32);

struct Flight {
    text: String,
    start: f64,
    side: f32,
    font: egui::FontId,
    galley: Option<(GalleyKey, Arc<Galley>)>,
}

impl Trails {
    fn launch(&mut self, text: String, clock: f64, font: egui::FontId) {
        self.right = !self.right;
        self.flights.push_back(Flight {
            text,
            font,
            start: clock,
            side: if self.right { 1.0 } else { -1.0 },
            galley: None,
        });
        while self.flights.len() > 4 {
            self.flights.pop_front();
        }
    }

    pub(super) fn caption(&mut self, words: String, clock: f64) {
        if self.caption.as_ref() == Some(&words) {
            return;
        }
        if let Some(old) = self.caption.take() {
            let is_streaming = words.starts_with(&old) || words.contains(tail(&old, 42));
            if !is_streaming && self.flights.iter().rev().nth(1).is_none_or(|f| clock - f.start > 0.65) {
                self.launch(tail(&old, 56).to_owned(), clock, ui_font(Weight::Medium, 18.0));
            }
        }
        self.caption = Some(words);
    }

    fn ready(&self, clock: f64, gap: f64) -> bool {
        self.flights.back().is_none_or(|flight| clock - flight.start >= gap)
    }

    pub(super) fn active(&self) -> bool {
        !self.flights.is_empty()
    }

    pub(super) fn update(&mut self, grooves: &[Groove], last: f64, clock: f64) {
        self.flights.retain(|flight| clock - flight.start < LIFE);
        if !self.ready(clock, 0.92) {
            return;
        }
        for groove in grooves {
            let Some(note) = groove.notes.iter().rev().find(|n| n.at <= clock) else {
                continue;
            };
            if note.at <= last || clock - note.at > 0.25 {
                continue;
            }
            let verb = match note.touch {
                Touch::Ask => "Question",
                Touch::Fail => "Failed",
                Touch::Done => "Finished",
                Touch::Look => "Read",
                Touch::Run => "Run",
                Touch::Edit => "Edit",
                Touch::Think => "Thinking",
                Touch::Write => "Writing",
                Touch::Start => "Started",
            };
            self.launch(format!("{verb}  /  {}", head(&groove.title, 30)), clock, groove.font(18.0, false));
            break;
        }
    }

    pub(super) fn paint(&mut self, painter: &Painter, record: &Record, clock: f64) {
        let radius = record.radius;
        let space = painter.clip_rect().width() * 0.5 - radius;
        if space < 78.0 {
            return;
        }
        let wrap_width = (space * 0.85).min(340.0);
        let (ppp_bits, atlas_gen) = frame_render_metrics(painter.ctx());
        let ink = record.text;
        let key: GalleyKey = (wrap_width.to_bits(), ppp_bits, atlas_gen, ink);
        for flight in &mut self.flights {
            let age = ((clock - flight.start) / LIFE).clamp(0.0, 1.0) as f32;
            let depth = 1.0 / (1.0 + age * age * 5.2);
            let fade = ((age * 9.0).min(1.0) * (1.0 - age * age)).powi(2);
            let galley = match &flight.galley {
                Some((cached_key, cached)) if *cached_key == key => {
                    #[cfg(test)]
                    {
                        self.galley_hits += 1;
                    }
                    Arc::clone(cached)
                }
                _ => {
                    let built = painter.layout(flight.text.clone(), flight.font.clone(), ink, wrap_width);
                    flight.galley = Some((key, Arc::clone(&built)));
                    built
                }
            };
            let scale = depth * (space / 230.0).clamp(0.65, 1.05);
            let x = radius + space * (0.18 + 0.32 * depth);
            let y = radius * (0.76 - age * 1.48);
            let at = record.center + vec2(flight.side * x, y);
            let angle = flight.side * (0.085 + 0.17 * age);
            let mut text = TextShape::new((-galley.size() * 0.5).to_pos2(), galley, ink)
                .with_angle_and_anchor(angle, Align2::CENTER_CENTER);
            text.transform(TSTransform::new(at.to_vec2(), scale));
            if record.dark {
                let mut shadow = text.clone();
                shadow.pos += Vec2::splat(1.25);
                painter.add(shadow.with_override_text_color(Color32::BLACK).with_opacity_factor(fade));
            }
            painter.add(text.with_opacity_factor(fade));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_words_wait_for_a_new_caption_and_expire() {
        let mut trails = Trails::default();
        trails.caption("One".into(), 0.0);
        trails.caption("One more word".into(), 0.5);
        assert!(!trails.active());
        trails.caption("Next message".into(), 1.0);
        assert_eq!(trails.flights[0].text, "One more word");
        trails.update(&[], 1.0, 4.0);
        assert!(!trails.active());
    }

    #[test]
    fn trail_galley_cache_hits_and_invalidates_on_color_or_width_change() {
        let ctx = egui::Context::default();
        let mut trails = Trails::default();
        trails.caption("First message".into(), 0.0);
        trails.caption("Second message".into(), 1.0);
        assert_eq!(trails.flights.len(), 1);

        let mut paint_at = |width: f32, text_color: Color32, clock: f64| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let record = Record {
                    center: egui::pos2(width * 0.5, 400.0),
                    radius: 200.0,
                    label: 40.0,
                    large: true,
                    edge: Color32::WHITE,
                    text: text_color,
                    mood: crate::band::Mood::Aurora,
                    dark: true,
                    heat: 0.0,
                    ring: None,
                };
                trails.paint(ui.painter(), &record, clock);
            });
            out.textures_delta.clear();
        };

        paint_at(1280.0, Color32::WHITE, 1.1);
        assert_eq!(trails.galley_hits, 0);
        paint_at(1280.0, Color32::WHITE, 1.2);
        assert_eq!(trails.galley_hits, 1);
        // Changing text color invalidates and rebuilds once, then hits again.
        paint_at(1280.0, Color32::BLACK, 1.3);
        assert_eq!(trails.galley_hits, 1);
        paint_at(1280.0, Color32::BLACK, 1.4);
        assert_eq!(trails.galley_hits, 2);
        // Changing viewport width changes wrap width, invalidating cleanly.
        paint_at(900.0, Color32::BLACK, 1.5);
        assert_eq!(trails.galley_hits, 2);
        paint_at(900.0, Color32::BLACK, 1.6);
        assert_eq!(trails.galley_hits, 3);
    }
}
