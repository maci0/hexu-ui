use super::*;
use crate::spydr::{ReplayFrame, ReplayHistory};
use crate::ui::widgets::tooltip;
use std::sync::Arc;

#[derive(Clone, Copy, Default, PartialEq)]
enum Speed {
    #[default]
    Auto,
    Fixed(u8),
}

impl Speed {
    const ALL: [Self; 5] = [
        Self::Auto,
        Self::Fixed(1),
        Self::Fixed(2),
        Self::Fixed(5),
        Self::Fixed(10),
    ];

    fn multiplier(self, duration: f64) -> f64 {
        match self {
            Self::Auto => (duration / 15.0).max(1.0),
            Self::Fixed(speed) => f64::from(speed),
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Fixed(1) => "1×",
            Self::Fixed(2) => "2×",
            Self::Fixed(5) => "5×",
            Self::Fixed(10) => "10×",
            _ => "Auto",
        }
    }
}

/// Between the frame of the controls and what is in it.
pub(super) const PADDING: Vec2 = Vec2::new(10.0, 8.0);

pub(super) struct Playback {
    history: ReplayHistory,
    pub(super) timeline: timeline::Projection,
    elapsed: f64,
    speed: Speed,
    playing: bool,
    drawn: Option<(u64, f64)>,
    frame: Option<(i64, Arc<ReplayFrame>)>,
}

impl Playback {
    pub(super) fn new(history: ReplayHistory, timeline: timeline::Projection, motion: bool) -> Self {
        let mut play = Self {
            history,
            timeline,
            elapsed: 0.0,
            speed: Speed::Auto,
            playing: false,
            drawn: None,
            frame: None,
        };
        play.playing = motion && play.duration() > 0.0;
        play
    }

    pub(super) fn duration(&self) -> f64 {
        self.history.end.saturating_sub(self.history.start) as f64
    }

    pub(super) fn bounds(&self) -> (i64, i64) {
        (self.history.start, self.history.end)
    }

    pub(super) fn position(&self) -> f64 {
        self.elapsed
    }

    pub(super) fn animation_time(&self) -> f64 {
        self.elapsed / Speed::Auto.multiplier(self.duration())
    }

    pub(super) fn timestamp(&self) -> i64 {
        self.history.start.saturating_add(self.elapsed.floor() as i64)
    }

    pub(super) fn tick(&mut self, frame: u64, time: f64, motion: bool, visible: bool) -> bool {
        if !motion {
            self.playing = false;
        }
        if !visible || !self.playing {
            self.drawn = None;
            return false;
        }
        let before = self.drawn.replace((frame, time));
        if let Some((previous_frame, previous_time)) = before
            && previous_frame.wrapping_add(1) == frame
        {
            let dt = (time - previous_time).clamp(0.0, 0.1);
            self.elapsed = (self.elapsed + dt * self.speed.multiplier(self.duration())).min(self.duration());
        }
        self.elapsed >= self.duration()
    }

    fn toggle(&mut self) {
        if !self.playing && self.elapsed >= self.duration() {
            self.elapsed = 0.0;
        }
        self.playing = !self.playing;
        self.drawn = None;
    }

    fn scrub(&mut self, elapsed: f64) {
        self.elapsed = elapsed.clamp(0.0, self.duration());
        self.playing = false;
        self.drawn = None;
    }

    pub(super) fn frame(&mut self) -> (i64, Arc<ReplayFrame>) {
        let at = self.history.change_at(self.timestamp());
        if let Some((key, frame)) = &self.frame
            && *key == at
        {
            return (at, Arc::clone(frame));
        }
        let frame = Arc::new(self.history.frame(at));
        self.frame = Some((at, Arc::clone(&frame)));
        (at, frame)
    }

    pub(super) fn show(&mut self, ui: &mut Ui, look: &Look, rect: Rect, visible: bool) -> bool {
        let p = &look.p;
        let moves = crate::motion::is_on();
        ui.interact(rect, ui.scope_id().with("replay_controls"), Sense::click_and_drag());
        plate(ui.painter(), p, rect, p.border_accent);
        let inside = rect.shrink2(PADDING);
        let actions = inside.with_max_y(inside.top() + ui_row(CONTROL_HEIGHT));
        let exit = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(actions)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if moves {
                        let (text, icon) = if self.playing {
                            ("Pause", Icon::Pause)
                        } else {
                            ("Play", Icon::Play)
                        };
                        let play_btn = TextButton::new(ButtonKind::Secondary, text)
                            .icon(icon)
                            .enabled(self.duration() > 0.0)
                            .show(ui, p);
                        if play_btn.clicked() {
                            self.toggle();
                        } else if self.duration() <= 0.0 {
                            play_btn.on_disabled_hover_ui(|ui| {
                                crate::ui::widgets::tooltip_text(ui, p, "Nothing to play in this run", None);
                            });
                        }
                    } else {
                        let can_step = self.elapsed < self.duration();
                        let step_btn = TextButton::new(ButtonKind::Secondary, "Step")
                            .enabled(can_step)
                            .show(ui, p);
                        if step_btn.clicked() {
                            let next = self.history.next_change(self.timestamp());
                            self.scrub(next.saturating_sub(self.history.start) as f64);
                        } else if !can_step {
                            step_btn.on_disabled_hover_ui(|ui| {
                                crate::ui::widgets::tooltip_text(ui, p, "At the end of the replay", None);
                            });
                        }
                    }

                    let speed_label = if actions.width() < ui_row(380.0) {
                        Cow::Borrowed(self.speed.label())
                    } else {
                        Cow::Owned(format!("{} speed", self.speed.label()))
                    };
                    let speed_area = ui.add_enabled_ui(moves, |ui| {
                        select(
                            ui,
                            p,
                            "spydr_replay_speed",
                            &speed_label,
                            SelectStyle {
                                tooltip: "Playback speed",
                                menu_width: 108.0,
                                max_text_width: 80.0,
                                ..Default::default()
                            },
                            |ui| {
                                for speed in Speed::ALL {
                                    if menu_row(
                                        ui,
                                        p,
                                        MenuRow {
                                            label: speed.label(),
                                            selected: self.speed == speed,
                                            ..Default::default()
                                        },
                                    )
                                    .clicked()
                                    {
                                        self.speed = speed;
                                    }
                                }
                            },
                        );
                    });
                    if !moves {
                        let resp = ui.interact(
                            speed_area.response.rect,
                            ui.scope_id().with("spydr_replay_speed_disabled"),
                            Sense::hover(),
                        );
                        tooltip(resp, p, "Playback speed is disabled with reduced motion", None);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let live = TextButton::new(ButtonKind::Secondary, "Live").show(ui, p);
                        let exit = tooltip(live, p, "End the replay and show the run as it is now", None).clicked();
                        ui.add_space(4.0);
                        let elapsed = format_duration_secs(self.elapsed as i64);
                        let total = format_duration_secs(self.duration() as i64);
                        let time_text = format!("{elapsed} / {total}");
                        let galley = cached_no_wrap_galley(ui.painter(), &time_text, ui_mono(11.0), p.foreground_muted);
                        if ui.available_width() >= galley.size().x + 4.0 {
                            let (at, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                            ui.painter().galley(at.min, galley, p.foreground_muted);
                        }
                        exit
                    })
                    .inner
                },
            )
            .inner;
        if exit {
            return true;
        }
        let slider = inside.with_min_y(actions.bottom() + 3.0);
        let before = self.elapsed;
        self.slider(ui, look, slider);
        if visible && self.elapsed != before {
            ui.ctx().request_repaint();
        }
        if visible && self.playing && moves {
            crate::pane::stays_live();
            ui.ctx().request_repaint();
        }
        false
    }

    fn slider(&mut self, ui: &mut Ui, look: &Look, rect: Rect) {
        let p = &look.p;
        let track = rect.shrink2(Vec2::new(7.0, 0.0));
        let length = track.width().max(1.0);
        let duration = self.duration();
        let id = ui.scope_id().with("spydr_replay_cursor");
        let response = ui.interact(rect, id, Sense::click_and_drag());
        crate::render_cache::record_widget(&response);
        if duration > 0.0 {
            if let Some(pointer) = response
                .interact_pointer_pos()
                .filter(|_| response.is_pointer_button_down_on() || response.clicked())
            {
                if !response.has_focus() {
                    response.request_focus();
                }
                self.scrub(f64::from((pointer.x - track.left()) / length) * duration);
            }
            if response.has_focus() {
                if let Some(ScrollKey::End(direction)) = ScrollKey::pending(ui.ctx()) {
                    ScrollKey::clear(ui.ctx());
                    self.scrub(if direction < 0.0 { 0.0 } else { duration });
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
                    if crate::motion::is_on() {
                        self.toggle();
                    } else if self.elapsed < duration {
                        let next = self.history.next_change(self.timestamp());
                        self.scrub(next.saturating_sub(self.history.start) as f64);
                    }
                }
                let step = (duration / 100.0).max(1.0);
                for (key, delta) in [(Key::ArrowLeft, -step), (Key::ArrowRight, step)] {
                    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                        self.scrub(self.elapsed + delta);
                    }
                }
            }
        }
        response.widget_info(|| WidgetInfo::slider(duration > 0.0, self.elapsed, "Replay position (seconds)"));
        let enabled = duration > 0.0;
        let hot = enabled && (response.hovered() || response.is_pointer_button_down_on() || response.has_focus());
        let x = track.left() + length * (self.elapsed / duration.max(1.0)) as f32;
        let head = Pos2::new(x.round(), track.center().y.round());
        let y = head.y;
        let painter = ui.painter();
        let half_h = if hot { 2.0 } else { 1.5 };
        let playhead = if enabled { look.playhead() } else { p.foreground_extra_muted };
        let rail = Rect::from_min_max(Pos2::new(track.left(), y - half_h), Pos2::new(track.right(), y + half_h));
        painter.rect_filled(rail, half_h, crate::ui::widgets::neutral_fill(p));
        if head.x > track.left() {
            let filled = Rect::from_min_max(Pos2::new(track.left(), y - half_h), Pos2::new(head.x, y + half_h));
            painter.rect_filled(filled, half_h, playhead);
        }
        painter.circle_filled(head, if hot { 5.0 } else { 4.0 }, playhead);
        crate::ui::widgets::paint_focus_ring(ui, p, rect, &response);
        if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback(moves: bool) -> Playback {
        let mut spydr = Spydr::default();
        let root = spydr.submit(
            &Draft::default(),
            Place {
                workspace: "test".into(),
                cwd: "/repo".into(),
            },
        );
        let (start, _) = spydr.replay_bounds(root).unwrap();
        let history = ReplayHistory::new(&spydr, root, start + 300, (start, start + 300));
        Playback::new(history, timeline::Projection::for_run(&spydr, root), moves)
    }

    #[test]
    fn auto_speed_keeps_short_runs_realtime_and_long_runs_near_fifteen_seconds() {
        assert_eq!(Speed::Auto.multiplier(0.0), 1.0);
        assert_eq!(Speed::Auto.multiplier(7.0), 1.0);
        assert_eq!(Speed::Auto.multiplier(300.0), 20.0);
        assert_eq!(Speed::Auto.multiplier(3600.0), 240.0);
        assert_eq!(Speed::Fixed(5).multiplier(300.0), 5.0);
    }

    #[test]
    fn play_pause_scrub_restart_and_exit() {
        let mut view = View {
            replay: Some(playback(true)),
            ..Default::default()
        };
        let play = view.replay.as_mut().unwrap();
        assert!(!play.tick(0, 1.0, true, true));
        assert!(!play.tick(1, 20.0, true, true));
        assert_eq!(play.position(), 2.0);
        play.toggle();
        assert!(!play.tick(2, 21.0, true, true));
        assert_eq!(play.position(), 2.0);
        play.scrub(200.0);
        assert_eq!(play.position(), 200.0);
        assert!(!play.playing);
        play.toggle();
        assert!(!play.tick(3, 22.0, true, false));
        assert!(!play.tick(5, 100.0, true, true));
        assert_eq!(play.position(), 200.0);
        assert!(!play.tick(8, 101.0, true, true));
        assert_eq!(play.position(), 200.0);
        play.scrub(299.0);
        play.toggle();
        assert!(!play.tick(9, 102.0, true, true));
        assert!(play.tick(10, 103.0, true, true));
        assert_eq!(play.position(), 300.0);
        assert!(view.exit_replay());
        assert!(view.replay.is_none());
        view.replay = Some(playback(true));
        assert_eq!(view.replay.as_ref().unwrap().position(), 0.0);
        assert!(view.step_back());
        assert!(view.replay.is_none());
    }

    #[test]
    fn reduced_motion_keeps_the_clock_still_and_allows_scrubbing() {
        let mut play = playback(false);
        assert!(!play.playing);
        play.scrub(45.0);
        assert!(!play.tick(0, 1.0, false, true));
        assert_eq!(play.position(), 45.0);
        play.toggle();
        assert!(!play.tick(1, 2.0, false, true));
        assert!(!play.playing);
        assert_eq!(play.position(), 45.0);
    }

    #[test]
    fn frame_cache_reuses_same_change_point_and_refreshes_on_new_change() {
        let mut spydr = Spydr::default();
        let root = spydr.submit(
            &Draft { title: "Root".into(), ..Default::default() },
            Place { workspace: "test".into(), cwd: "/repo".into() },
        );
        spydr.grow(root, &["Child"]);
        spydr.retime_test_run(root);
        let bounds = spydr.replay_bounds(root).unwrap();
        let history = ReplayHistory::new(&spydr, root, bounds.1, bounds);
        let mut play = Playback::new(history, timeline::Projection::for_run(&spydr, root), false);

        let (at_a, frame_a) = play.frame();
        let (at_b, frame_b) = play.frame();
        assert_eq!(at_a, at_b);
        assert!(Arc::ptr_eq(&frame_a, &frame_b));

        let next = play.history.next_change(play.timestamp());
        play.scrub(next.saturating_sub(play.history.start) as f64);
        let (at_c, frame_c) = play.frame();
        assert_ne!(at_a, at_c);
        assert!(!Arc::ptr_eq(&frame_a, &frame_c));
        let (at_d, frame_d) = play.frame();
        assert_eq!(at_c, at_d);
        assert!(Arc::ptr_eq(&frame_c, &frame_d));
    }
}
