use super::status::PillAction;
use crate::display::plural;
use crate::icons::Icon;
use crate::protocol::{ScheduleSummary, ScheduleTarget};
use crate::state::{AppState, ConnectionState, ScheduleDerivedState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::schedules;
use crate::ui::subagents::{Mark, pill};
use crate::ui::widgets::{
    IconButton, MenuRow, cached_no_wrap_galley, confirm_removal, menu_caption, menu_row,
    menu_separator, paint_hover, paint_spinner, paint_truncated_text, tooltip,
};
use egui::{Align, Color32, CornerRadius, Layout, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

const HEARTBEAT_ROW_HEIGHT: f32 = 48.0;
/// The width of the three buttons of a row.
const ROW_BUTTONS: f32 = 86.0;

/// Live (active or paused) heartbeats targeting `agent_id`, sorted with the earliest upcoming
/// active run first, then by creation time and id.
fn agent_heartbeats<'a>(
    state: &'a AppState,
    agent_id: &str,
) -> Vec<(&'a ScheduleSummary, ScheduleDerivedState)> {
    let mut matched: Vec<(&ScheduleSummary, ScheduleDerivedState)> = state
        .schedules
        .items
        .iter()
        .filter_map(|schedule| {
            let matches_agent =
                matches!(&schedule.target, ScheduleTarget::Agent { agent_id: id } if id == agent_id);
            if !matches_agent {
                return None;
            }
            let derived = state.schedule_derived_state(schedule);
            derived.is_runnable().then_some((schedule, derived))
        })
        .collect();
    if matched.len() > 1 {
        matched.sort_by_cached_key(|&(schedule, derived)| {
            let next_run = if derived == ScheduleDerivedState::Active {
                heartbeat_next_run_secs(schedule).unwrap_or(i64::MAX)
            } else {
                i64::MAX
            };
            (next_run, schedule.created_at.as_str(), schedule.id.as_str())
        });
    }
    matched
}

fn heartbeat_next_run_secs(schedule: &ScheduleSummary) -> Option<i64> {
    schedule
        .next_run_at
        .as_deref()?
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_second)
}

/// Formats a heartbeat's next run time in `zone`: `"10:10 AM"` today, `"Wed 10:10 AM"` within
/// the week, and `"Jan 15, 10:10 AM"` after that.
fn format_heartbeat_run_time_in(
    ts: jiff::Timestamp,
    now_secs: i64,
    zone: &jiff::tz::TimeZone,
) -> String {
    let at = ts.to_zoned_datetime(zone.clone());
    let hour24 = at.hour();
    let (hour12, period) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        _ => (hour24 - 12, "PM"),
    };
    let time = format!("{hour12}:{:02} {period}", at.minute());
    let now_ts = jiff::Timestamp::from_second(now_secs).unwrap_or(ts);
    let now_date = now_ts.to_zoned_datetime(zone.clone()).date();
    let days_ahead = now_date
        .until(at.date())
        .map(|span| span.get_days())
        .unwrap_or(0);
    if days_ahead <= 0 {
        time
    } else if days_ahead < 7 {
        format!("{} {time}", at.strftime("%a"))
    } else {
        format!("{}, {time}", at.strftime("%b %-d"))
    }
}

fn heartbeat_when_label(
    derived: ScheduleDerivedState,
    next_run_at: Option<&str>,
    now_secs: i64,
    hide_past: bool,
    zone: &jiff::tz::TimeZone,
) -> Option<String> {
    if derived == ScheduleDerivedState::Paused {
        return Some("Paused".to_owned());
    }
    let ts = next_run_at?.parse::<jiff::Timestamp>().ok()?;
    if hide_past && ts.as_second() <= now_secs {
        return None;
    }
    Some(format!("next {}", format_heartbeat_run_time_in(ts, now_secs, zone)))
}

/// Summary label for the composer heartbeat pill (e.g. `"1 heartbeat · next 10:10 AM"`).
fn heartbeat_pill_label(
    heartbeats: &[(&ScheduleSummary, ScheduleDerivedState)],
    now_secs: i64,
    hide_past: bool,
    zone: &jiff::tz::TimeZone,
) -> String {
    let counted = plural(heartbeats.len(), "heartbeat");
    let all_paused = heartbeats
        .iter()
        .all(|(_, derived)| *derived == ScheduleDerivedState::Paused);
    if all_paused {
        return format!("{counted} · Paused");
    }
    let soonest = heartbeats.iter().find_map(|(schedule, derived)| {
        if *derived != ScheduleDerivedState::Active {
            return None;
        }
        let ts = schedule.next_run_at.as_deref()?.parse::<jiff::Timestamp>().ok()?;
        if hide_past && ts.as_second() <= now_secs {
            return None;
        }
        Some(ts)
    });
    match soonest {
        Some(ts) => format!("{counted} · next {}", format_heartbeat_run_time_in(ts, now_secs, zone)),
        None => counted,
    }
}

/// Seconds until the heartbeat pill's text or visibility can change on its own (next run rollover,
/// heartbeat expiry, or local midnight changing a future-day label).
fn heartbeat_next_change_secs(
    heartbeats: &[(&ScheduleSummary, ScheduleDerivedState)],
    now_secs: i64,
    zone: &jiff::tz::TimeZone,
) -> Option<i64> {
    let mut soonest: Option<i64> = None;
    let mut consider = |delta: i64| {
        if delta > 0 {
            soonest = Some(soonest.map_or(delta, |cur| cur.min(delta)));
        }
    };
    let mut shows_future_day = false;
    let now_date = jiff::Timestamp::from_second(now_secs)
        .ok()
        .map(|ts| ts.to_zoned_datetime(zone.clone()).date());

    for &(schedule, derived) in heartbeats {
        if let Some(exp) = schedule
            .expires_at
            .as_deref()
            .and_then(|iso| iso.parse::<jiff::Timestamp>().ok())
        {
            consider(exp.as_second() - now_secs + 1);
        }
        if derived == ScheduleDerivedState::Active
            && let Some(next) = schedule
                .next_run_at
                .as_deref()
                .and_then(|iso| iso.parse::<jiff::Timestamp>().ok())
        {
            let diff = next.as_second() - now_secs;
            if diff > 0 {
                consider(diff + 1);
                if let Some(today) = now_date
                    && next.to_zoned_datetime(zone.clone()).date() > today
                {
                    shows_future_day = true;
                }
            }
        }
    }
    if shows_future_day
        && let Some(today) = now_date
        && let Ok(tomorrow) = today.tomorrow()
        && let Ok(midnight) = tomorrow.to_zoned_datetime(zone.clone())
    {
        consider(midnight.timestamp().as_second() - now_secs + 1);
    }
    soonest
}

/// Composer pill showing the selected agent's active/paused heartbeats and a popup to manage them.
pub(super) fn show_heartbeat_pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
) -> Option<PillAction> {
    let heartbeats = agent_heartbeats(state, agent_id);
    if heartbeats.is_empty() {
        return None;
    }

    let now_secs = state.frame_now_secs;
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let hide_past = !connected;
    let zone = jiff::tz::TimeZone::system();

    if let Some(delay) = heartbeat_next_change_secs(&heartbeats, now_secs, &zone) {
        crate::pane::changes_in(delay);
    }

    let mut action = None;
    let has_passed_run = heartbeats.iter().any(|(schedule, derived)| {
        *derived == ScheduleDerivedState::Active
            && heartbeat_next_run_secs(schedule).is_some_and(|at| at <= now_secs)
    });
    if has_passed_run && connected && !state.schedules.loading {
        if state
            .schedules
            .last_fetched
            .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(5))
        {
            action = Some(PillAction::RefreshSchedules);
        } else if state.schedules.last_fetched.is_some() {
            crate::pane::changes_in(5);
        }
    }

    let label = heartbeat_pill_label(&heartbeats, now_secs, hide_past, &zone);
    let popup_id = ui.make_persistent_id(("composer_heartbeats", agent_id));
    let confirm_id = popup_id.with("confirm_delete");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    if !open {
        ui.ctx().data_mut(|d| d.remove_temp::<String>(confirm_id));
    }

    let resp = pill(ui, state, p, &[(Mark::Icon(Icon::Activity), label.clone())], open);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));

    if resp.clicked()
        && !open
        && connected
        && !state.schedules.loading
        && state
            .schedules
            .last_fetched
            .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(5))
    {
        action = Some(PillAction::RefreshSchedules);
    }

    let mut confirming = ui.ctx().data(|d| d.get_temp::<String>(confirm_id));
    let confirming_before = confirming.clone();

    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let titles = heartbeats.iter().take(24).map(|(schedule, _)| {
                let font = ui_font(Weight::Medium, 13.0);
                cached_no_wrap_galley(ui.painter(), &schedule.display_title(), font, Color32::PLACEHOLDER).size().x
            });
            // The margins of a row and the room for its buttons.
            let widest = titles.fold(0.0, f32::max) + 20.0 + ui_row(ROW_BUTTONS);
            let viewport_max = (ui.ctx().viewport_rect().width() - 24.0).max(220.0);
            let min_w = ui_row(380.0).min(viewport_max);
            let max_w = 520.0_f32.min(viewport_max).max(min_w);
            ui.set_width(widest.clamp(min_w, max_w));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Heartbeats");

            let row_h = ui_row(HEARTBEAT_ROW_HEIGHT);
            let max_h = (ui.ctx().viewport_rect().height() - 140.0).clamp(row_h, 300.0);
            let height = (heartbeats.len() as f32 * row_h).min(max_h);
            egui::ScrollArea::vertical()
                .id_salt("composer_heartbeat_rows")
                .max_height(height)
                .min_scrolled_height(height)
                .show_rows(ui, row_h, heartbeats.len(), |ui, visible| {
                    for &(schedule, derived) in &heartbeats[visible] {
                        let row_act = ui
                            .push_id(&schedule.id, |ui| {
                                show_heartbeat_row(
                                    ui,
                                    state,
                                    p,
                                    schedule,
                                    derived,
                                    connected,
                                    hide_past,
                                    &zone,
                                    &mut confirming,
                                )
                            })
                            .inner;
                        if let Some(row_act) = row_act {
                            action = Some(row_act);
                        }
                    }
                });

            if state.config.builtin_plugin_uis.use_schedules() {
                menu_separator(ui, p);
                let open_row = MenuRow {
                    icon: Some(Icon::Clock),
                    label: "Open Schedules",
                    ..Default::default()
                };
                if menu_row(ui, p, open_row).clicked() {
                    confirming = None;
                    action = Some(PillAction::OpenSchedules(agent_id.to_owned()));
                    ui.close();
                }
            }
        });

    if confirming != confirming_before {
        ui.ctx().data_mut(|d| match confirming {
            Some(id) => {
                let _ = d.insert_temp(confirm_id, id);
            }
            None => {
                let _ = d.remove_temp::<String>(confirm_id);
            }
        });
    }

    if !open {
        let tip = if heartbeats.len() == 1 {
            let (first, _) = heartbeats[0];
            format!("{} · {}", first.display_title(), schedules::format_cadence(&first.cadence))
        } else {
            "Heartbeats".to_owned()
        };
        tooltip(resp, p, &tip, None);
    }
    action
}

/// One heartbeat entry inside the composer heartbeat popover.
#[allow(clippy::too_many_arguments)]
fn show_heartbeat_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    schedule: &ScheduleSummary,
    derived: ScheduleDerivedState,
    connected: bool,
    hide_past: bool,
    zone: &jiff::tz::TimeZone,
    confirming_delete: &mut Option<String>,
) -> Option<PillAction> {
    let id = &schedule.id;
    let is_pending = state.schedules.pending_actions.contains(id);
    if !connected && confirming_delete.as_deref() == Some(id.as_str()) {
        *confirming_delete = None;
    }
    let is_confirming = confirming_delete.as_deref() == Some(id.as_str());
    let paused = derived == ScheduleDerivedState::Paused;

    let size = Vec2::new(ui.available_width(), ui_row(HEARTBEAT_ROW_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let row_radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(2)
    } else {
        CornerRadius::same(6)
    };
    paint_hover(ui, p, resp.id, rect, row_radius, resp.hovered());

    let controls_width = if is_confirming {
        ui_row(140.0)
    } else if is_pending {
        ui_row(34.0)
    } else {
        ui_row(ROW_BUTTONS)
    };
    let left = rect.left() + 10.0;
    let text_right = (rect.right() - controls_width - 8.0).max(left);
    let upper = rect.center().y - ui_row(9.0);
    let lower = rect.center().y + ui_row(9.0);

    let title = schedule.display_title();
    let cadence = schedules::format_cadence(&schedule.cadence);
    let when = heartbeat_when_label(
        derived,
        schedule.next_run_at.as_deref(),
        state.frame_now_secs,
        hide_past,
        zone,
    );
    let facts = match when {
        Some(when) => format!("{cadence} · {when}"),
        None => cadence,
    };

    let avail_w = text_right - left;
    let title_w = paint_truncated_text(
        ui.painter(),
        left,
        upper,
        avail_w,
        &title,
        ui_font(Weight::Medium, 13.0),
        p.foreground,
    );
    let facts_w = paint_truncated_text(
        ui.painter(),
        left,
        lower,
        avail_w,
        &facts,
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    if title_w > avail_w - 4.0 || facts_w > avail_w - 4.0 {
        tooltip(resp, p, &format!("{title}\n{facts}"), None);
    }

    let controls_rect = Rect::from_min_max(
        Pos2::new(text_right + 4.0, rect.top()),
        Pos2::new(rect.right() - 8.0, rect.bottom()),
    );
    let mut controls = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(controls_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    controls.spacing_mut().item_spacing.x = 2.0;

    if is_pending {
        let (spin_rect, _) = controls.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        paint_spinner(
            controls.painter(),
            spin_rect.center(),
            5.5,
            p.foreground_muted,
            state.anim_time(),
        );
        if crate::motion::is_on() {
            controls.ctx().request_repaint();
        }
        return None;
    }

    if is_confirming {
        let answer = confirm_removal(&mut controls, p, "Delete")?;
        *confirming_delete = None;
        return answer.then(|| PillAction::DeleteHeartbeat(id.clone()));
    }

    let mut action = None;
    controls.add_enabled_ui(connected, |ui| {
        let delete_btn = IconButton::new(Icon::Trash, "Delete").small().danger();
        if delete_btn.show(ui, p).clicked() {
            *confirming_delete = Some(id.clone());
        }
        let (toggle_icon, toggle_label) = if paused {
            (Icon::Play, "Resume")
        } else {
            (Icon::Pause, "Pause")
        };
        if IconButton::new(toggle_icon, toggle_label).small().show(ui, p).clicked() {
            *confirming_delete = None;
            action = Some(if paused {
                PillAction::ResumeHeartbeat(id.clone())
            } else {
                PillAction::PauseHeartbeat(id.clone())
            });
        }
        if IconButton::new(Icon::Zap, "Run now").small().show(ui, p).clicked() {
            *confirming_delete = None;
            action = Some(PillAction::RunHeartbeatNow(id.clone()));
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::UiCommand;
    use crate::ui::composer::show_composer;
    use crate::ui::composer::status::show_status_pills;
    use egui::Modifiers;
    use serde_json::json;

    fn make_heartbeat_schedule(
        id: &str,
        agent_id: &str,
        name: Option<&str>,
        status: &str,
        next_run_at: Option<&str>,
        every_ms: u64,
    ) -> ScheduleSummary {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "prompt": "Check CI status",
            "cadence": { "type": "every", "everyMs": every_ms },
            "target": { "type": "agent", "agentId": agent_id },
            "status": status,
            "createdAt": "2026-12-30T09:00:00Z",
            "updatedAt": "2026-12-30T09:00:00Z",
            "nextRunAt": next_run_at,
        }))
        .unwrap()
    }

    fn make_new_agent_schedule(id: &str, next_run_at: Option<&str>) -> ScheduleSummary {
        serde_json::from_value(json!({
            "id": id,
            "name": "Nightly job",
            "prompt": "Run nightly build",
            "cadence": { "type": "every", "everyMs": 3_600_000 },
            "target": { "type": "new-agent", "config": { "provider": "claude", "cwd": "/repo" } },
            "status": "active",
            "createdAt": "2026-12-30T09:00:00Z",
            "updatedAt": "2026-12-30T09:00:00Z",
            "nextRunAt": next_run_at,
        }))
        .unwrap()
    }

    #[test]
    fn heartbeat_pill_hides_when_agent_has_no_live_heartbeats() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.frame_now_secs = "2026-12-30T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();

        let render_pills = |state: &AppState| -> Vec<String> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 200.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    show_status_pills(ui, state, &state.palette, "agent-0", false);
                });
            });
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|item| match item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        // Empty schedule list: hidden.
        assert!(agent_heartbeats(&state, "agent-0").is_empty());
        assert!(!render_pills(&state).iter().any(|t| t.contains("heartbeat")));

        // Only schedules for other agents, new-agent schedules, completed, and expired heartbeats: hidden.
        let mut expired = make_heartbeat_schedule(
            "hb-expired",
            "agent-0",
            Some("Expired"),
            "active",
            Some("2026-12-30T10:10:00Z"),
            600_000,
        );
        expired.expires_at = Some("2026-12-30T09:59:00Z".into());
        state.schedules.items = vec![
            make_new_agent_schedule("sched-1", Some("2026-12-30T10:10:00Z")),
            make_heartbeat_schedule(
                "hb-other",
                "agent-other",
                Some("Other agent"),
                "active",
                Some("2026-12-30T10:10:00Z"),
                600_000,
            ),
            make_heartbeat_schedule(
                "hb-done",
                "agent-0",
                Some("Done"),
                "completed",
                None,
                600_000,
            ),
            expired,
        ];
        assert!(agent_heartbeats(&state, "agent-0").is_empty());
        let texts = render_pills(&state);
        assert!(
            !texts.iter().any(|t| t.contains("heartbeat")),
            "pill should stay hidden, got {texts:?}"
        );
    }

    #[test]
    fn heartbeat_pill_formats_counts_earliest_next_run_and_paused_states() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let utc = jiff::tz::TimeZone::UTC;
        let now = "2026-12-30T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        state.frame_now_secs = now;

        // 1 active heartbeat today.
        state.schedules.items = vec![make_heartbeat_schedule(
            "hb-1",
            "agent-0",
            Some("Watch CI"),
            "active",
            Some("2026-12-30T10:10:00Z"),
            600_000,
        )];
        let one = agent_heartbeats(&state, "agent-0");
        assert_eq!(one.len(), 1);
        assert_eq!(
            heartbeat_pill_label(&one, now, false, &utc),
            "1 heartbeat · next 10:10 AM"
        );
        assert_eq!(heartbeat_next_change_secs(&one, now, &utc), Some(601));

        // 2 active heartbeats (out of order): picks earliest next_run_at and pluralizes.
        state.schedules.items = vec![
            make_heartbeat_schedule(
                "hb-later",
                "agent-0",
                Some("Later"),
                "active",
                Some("2026-12-30T14:30:00Z"),
                1_800_000,
            ),
            make_heartbeat_schedule(
                "hb-sooner",
                "agent-0",
                Some("Sooner"),
                "active",
                Some("2026-12-30T10:10:00Z"),
                600_000,
            ),
        ];
        let two = agent_heartbeats(&state, "agent-0");
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].0.id, "hb-sooner");
        assert_eq!(two[1].0.id, "hb-later");
        assert_eq!(
            heartbeat_pill_label(&two, now, false, &utc),
            "2 heartbeats · next 10:10 AM"
        );

        // Within the week and beyond a week formatting.
        let next_day = "2027-01-01T08:05:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(format_heartbeat_run_time_in(next_day, now, &utc), "Fri 8:05 AM");
        let next_month = "2027-01-15T00:15:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            format_heartbeat_run_time_in(next_month, now, &utc),
            "Jan 15, 12:15 AM"
        );

        // All paused shows compact Paused status.
        state.schedules.items = vec![make_heartbeat_schedule(
            "hb-paused",
            "agent-0",
            Some("Paused watch"),
            "paused",
            None,
            600_000,
        )];
        let paused = agent_heartbeats(&state, "agent-0");
        assert_eq!(
            heartbeat_pill_label(&paused, now, false, &utc),
            "1 heartbeat · Paused"
        );

        // Active without next_run_at (or past while disconnected) omits next time cleanly.
        state.schedules.items = vec![make_heartbeat_schedule(
            "hb-no-next",
            "agent-0",
            Some("Resuming"),
            "active",
            None,
            600_000,
        )];
        let no_next = agent_heartbeats(&state, "agent-0");
        assert_eq!(heartbeat_pill_label(&no_next, now, false, &utc), "1 heartbeat");

        state.schedules.items = vec![make_heartbeat_schedule(
            "hb-past",
            "agent-0",
            Some("Past"),
            "active",
            Some("2026-12-30T09:55:00Z"),
            600_000,
        )];
        let past = agent_heartbeats(&state, "agent-0");
        assert_eq!(heartbeat_pill_label(&past, now, true, &utc), "1 heartbeat");
    }

    #[test]
    fn heartbeat_pill_popup_lists_details_and_opens_schedules_or_mutates() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(Default::default());
        state.frame_now_secs = "2026-12-30T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        let snapshot = serde_json::from_value(json!({
            "id": "agent-0",
            "title": "CI Watcher",
            "cwd": "/repo",
            "status": "idle",
            "provider": "claude"
        }))
        .unwrap();
        state
            .agents
            .insert("agent-0".into(), crate::state::AgentEntry::from_snapshot(snapshot, None));
        state.selected_agent_id = Some("agent-0".into());
        state.schedules.items = vec![
            make_heartbeat_schedule(
                "hb-1",
                "agent-0",
                Some("Check PR"),
                "active",
                Some("2026-12-30T10:10:00Z"),
                600_000,
            ),
            make_heartbeat_schedule(
                "hb-2",
                "agent-0",
                Some("Nightly check"),
                "paused",
                None,
                3_600_000,
            ),
        ];

        let run_frame = |state: &mut AppState, events: Vec<egui::Event>| -> Vec<egui::epaint::ClippedShape> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 700.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("test_hb_composer").show(ui, |ui| show_composer(ui, state));
            });
            out.textures_delta.clear();
            out.shapes
        };

        let click_at = |state: &mut AppState, at: Pos2| {
            run_frame(state, vec![egui::Event::PointerMoved(at)]);
            run_frame(
                state,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            run_frame(
                state,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        };

        // Let the bottom panel settle its layout height before locating the pill.
        let mut shapes = Vec::new();
        for _ in 0..3 {
            shapes = run_frame(&mut state, Vec::new());
        }
        let pill_pos = shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("2 heartbeats · next ") => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("composer should render 2 heartbeats pill");
        click_at(&mut state, pill_pos);

        // Measure and render the opened popup.
        let mut popup_shapes = Vec::new();
        for _ in 0..3 {
            popup_shapes = run_frame(&mut state, Vec::new());
        }
        let texts: Vec<String> = popup_shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Heartbeats"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Check PR"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Nightly check"), "texts={texts:?}");
        assert!(
            texts.iter().any(|t| t.starts_with("Every 10 minutes · next ")),
            "texts={texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Every hour · Paused"),
            "texts={texts:?}"
        );
        assert!(texts.iter().any(|t| t == "Open Schedules"), "texts={texts:?}");

        // Click "Open Schedules" and verify view switches to Schedules and requests a refresh.
        let open_pos = popup_shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Open Schedules" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("popup should contain Open Schedules");
        click_at(&mut state, open_pos);
        assert_eq!(state.active_view, crate::state::ActiveView::Schedules);
        assert!(std::iter::from_fn(|| cmd_rx.try_recv().ok())
            .any(|cmd| matches!(cmd, UiCommand::ListSchedules)));
    }

    #[test]
    fn heartbeat_row_actions_dispatch_pause_resume_run_now_and_confirmed_delete() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.frame_now_secs = "2026-12-30T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        let zone = jiff::tz::TimeZone::UTC;

        let active = make_heartbeat_schedule(
            "hb-active",
            "agent-0",
            Some("Check PR"),
            "active",
            Some("2026-12-30T10:10:00Z"),
            600_000,
        );
        let paused = make_heartbeat_schedule(
            "hb-paused",
            "agent-0",
            Some("Nightly check"),
            "paused",
            None,
            3_600_000,
        );

        let click_row_x = |schedule: &ScheduleSummary,
                           derived: ScheduleDerivedState,
                           confirming: &mut Option<String>,
                           x: f32|
         -> Option<PillAction> {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(380.0, 100.0));
            let mut result = None;
            let mut run = |events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    ui.set_width(380.0);
                    if let Some(act) = show_heartbeat_row(
                        ui,
                        &state,
                        &state.palette,
                        schedule,
                        derived,
                        true,
                        false,
                        &zone,
                        confirming,
                    ) {
                        result = Some(act);
                    }
                });
                out.textures_delta.clear();
            };
            let at = Pos2::new(x, ui_row(HEARTBEAT_ROW_HEIGHT) * 0.5);
            run(Vec::new());
            run(vec![egui::Event::PointerMoved(at)]);
            run(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }]);
            run(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }]);
            result
        };

        // Right-to-left icons at the right end of 380px row: Delete (~360), Pause/Resume (~334), Run now (~308).
        let mut confirming = None;
        let pause_act = click_row_x(&active, ScheduleDerivedState::Active, &mut confirming, 334.0);
        assert!(
            matches!(pause_act, Some(PillAction::PauseHeartbeat(ref id)) if id == "hb-active"),
            "expected PauseHeartbeat"
        );

        let run_act = click_row_x(&active, ScheduleDerivedState::Active, &mut confirming, 308.0);
        assert!(
            matches!(run_act, Some(PillAction::RunHeartbeatNow(ref id)) if id == "hb-active"),
            "expected RunHeartbeatNow"
        );

        let resume_act = click_row_x(&paused, ScheduleDerivedState::Paused, &mut confirming, 334.0);
        assert!(
            matches!(resume_act, Some(PillAction::ResumeHeartbeat(ref id)) if id == "hb-paused"),
            "expected ResumeHeartbeat"
        );

        // First click on Delete asks for confirmation instead of deleting immediately.
        let del_first = click_row_x(&active, ScheduleDerivedState::Active, &mut confirming, 360.0);
        assert!(del_first.is_none());
        assert_eq!(confirming.as_deref(), Some("hb-active"));

        // Clicking "Delete" in the confirmation bar dispatches DeleteHeartbeat.
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(380.0, 100.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                ui.set_width(380.0);
                show_heartbeat_row(
                    ui,
                    &state,
                    &state.palette,
                    &active,
                    ScheduleDerivedState::Active,
                    true,
                    false,
                    &zone,
                    &mut confirming,
                );
            },
        );
        out.textures_delta.clear();
        let confirm_delete_x = out
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Delete" => {
                    Some(text.visual_bounding_rect().center().x)
                }
                _ => None,
            })
            .expect("confirmation bar should render Delete button");
        let del_confirmed = click_row_x(
            &active,
            ScheduleDerivedState::Active,
            &mut confirming,
            confirm_delete_x,
        );
        assert!(
            matches!(del_confirmed, Some(PillAction::DeleteHeartbeat(ref id)) if id == "hb-active"),
            "expected DeleteHeartbeat after confirmation"
        );
        assert!(confirming.is_none());
    }
}
