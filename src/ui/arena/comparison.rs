use super::*;
use crate::display::format_duration_secs;
use crate::time::Instant;

pub(super) fn show(ui: &mut Ui, state: &AppState, round: &Round) -> Option<String> {
    let p = &state.palette;
    let asks = |id: &str| {
        state
            .agents
            .get(id)
            .is_some_and(|agent| agent.snapshot.agent_status() == AgentStatus::NeedsInput)
    };
    let now = Instant::now();
    let judge = &round.roles[2];
    let ruling = round.bout(asks).ruling;
    let mut open = card(ui, p, |ui| {
        let title = match ruling {
            _ if round.stopped => "Round stopped",
            Ruling::Winner(0) => "Answer A wins",
            Ruling::Winner(_) => "Answer B wins",
            Ruling::Tie => "Tie",
            Ruling::Deliberating if judge.agent_id.as_deref().is_some_and(asks) => {
                "Judge needs your input"
            }
            Ruling::Deliberating => "Judging the answers",
            Ruling::None => "Waiting for both answers",
            Ruling::NoContest if matches!(judge.stage, Stage::Answer(_)) => "No clear verdict",
            Ruling::NoContest => "No verdict",
        };
        heading(ui, p, title);
        let opened = details(ui, state, judge, "Judge", now);
        match &judge.stage {
            Stage::Answer(answer) => show_reply_labeled(
                ui,
                state,
                judge,
                arena::opinion(answer),
                Some("judge’s comparison"),
            ),
            Stage::Failed(error) if !round.stopped => show_failure(ui, p, error, false),
            _ => {}
        }
        opened
    });
    ui.add_space(GAP);
    card(ui, p, |ui| {
        heading(ui, p, "Question");
        ui.add_space(4.);
        let font = egui::FontId::proportional(state.config.content_font_size);
        egui::ScrollArea::vertical()
            .id_salt("comparison-question")
            .max_height(message_box_height(ui, font.size) * 0.5)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let prompt = RichText::new(&round.prompt).font(font).color(p.foreground);
                ui.add(egui::Label::new(prompt).wrap().selectable(true));
            });
    });
    ui.add_space(GAP);
    show_sides(ui, p, |ui, side| {
        let role = &round.roles[side];
        let title = ["Answer A", "Answer B"][side];
        let label = ["answer A", "answer B"][side];
        let (tone, status) = answer_status(round, side, role.agent_id.as_deref().is_some_and(asks));
        let status_badge = |ui: &mut Ui| {
            badge(ui, p, tone, status).widget_info(|| {
                egui::WidgetInfo::labeled(Role::Label, ui.is_enabled(), format!("{title}, {status}"))
            });
        };
        let title_font = ui_font(Weight::SemiBold, 16.);
        let title_w = super::widgets::cached_no_wrap_galley(ui.painter(), title, title_font.clone(), p.foreground)
            .size()
            .x;
        let inline_min = ui_row(22.0) + 16.0 + title_w + super::widgets::badge_width(ui, status) + 12.0;
        if ui.available_width() >= inline_min {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                role_disc(ui, p, side);
                ui.label(
                    RichText::new(title)
                        .font(title_font)
                        .color(p.foreground),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    status_badge(ui);
                });
            });
            ui.add_space(4.);
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                role_disc(ui, p, side);
                ui.label(
                    RichText::new(title)
                        .font(title_font)
                        .color(p.foreground),
                );
            });
            ui.add_space(4.);
            status_badge(ui);
        }
        if let Some(id) = details(ui, state, role, ROLES[side], now) {
            open = Some(id);
        }
        match &role.stage {
            Stage::Answer(answer) => show_reply_labeled(ui, state, role, answer, Some(label)),
            Stage::Running if !role.agent_id.as_deref().is_some_and(asks) => {
                if let Some(doing) = live_activity(&role.activity) {
                    ui.add_space(4.);
                    ui.add(egui::Label::new(muted(p, doing)).wrap());
                }
            }
            Stage::Failed(error) if !round.stopped => show_failure(ui, p, error, false),
            _ => {}
        }
    });
    open
}

pub(super) fn heading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(ui_font(Weight::SemiBold, 18.))
            .color(p.foreground),
    );
    ui.add_space(4.);
}

fn answer_status(round: &Round, side: usize, asks: bool) -> (Tone, &'static str) {
    match &round.roles[side].stage {
        Stage::Waiting | Stage::Creating(..) => (Tone::Neutral, "Starting"),
        Stage::Running if asks => (Tone::Warning, "Needs your input"),
        Stage::Running => (Tone::Info, "Answering"),
        Stage::Reading(..) => (Tone::Info, "Retrieving answer"),
        Stage::Answer(_) => (Tone::Success, "Complete"),
        Stage::Failed(_) if round.stopped => (Tone::Neutral, "Stopped"),
        Stage::Failed(_) => (Tone::Danger, "Failed"),
    }
}

fn live_activity(activity: &Activity) -> Option<String> {
    match &activity.doing {
        Some(Doing::Thinking) => Some("Thinking…".to_owned()),
        Some(Doing::Writing) => Some("Writing answer…".to_owned()),
        Some(Doing::Tool(name)) => Some(format!("Using {name}…")),
        None => None,
    }
}

fn details(
    ui: &mut Ui,
    state: &AppState,
    role: &Participant,
    name: &str,
    now: Instant,
) -> Option<String> {
    let p = &state.palette;
    let agent = role.agent_id.as_ref().and_then(|id| state.agents.get(id));
    let choice = resolved_choice(state, role);
    let summary = model_line(&state.providers, &choice, "");
    if !summary.is_empty() {
        ui.add_space(4.);
        ui.add(egui::Label::new(muted(p, summary)).wrap());
    }
    let mut metrics = Vec::new();
    if let Some(elapsed) = role.elapsed(now) {
        metrics.push(format!(
            "{} elapsed",
            format_duration_secs(elapsed.as_secs() as i64)
        ));
        if role.clock_running() {
            let next = Duration::from_secs(1) - Duration::from_nanos(elapsed.subsec_nanos().into());
            crate::pane::changes_in_duration(next);
        }
    }
    if let Some(usage) = &role.usage {
        for (label, count) in [
            ("input", usage.input_tokens),
            ("output", usage.output_tokens),
            ("cached input", usage.cache_read_input_tokens),
        ] {
            if let Some(count) = count {
                metrics.push(format!("{count} {label} tokens"));
            }
        }
        if let Some(cost) = usage
            .total_cost_usd
            .filter(|cost| cost.is_finite() && *cost >= 0.)
        {
            let formatted = if cost > 0. && cost < 0.01 {
                format!("USD ${cost:.4}")
            } else {
                format!("USD ${cost:.2}")
            };
            metrics.push(formatted);
        }
    }
    if !metrics.is_empty() {
        ui.add_space(4.);
        ui.add(egui::Label::new(muted(p, metrics.join(" · "))).wrap());
    }
    if agent.is_some() {
        ui.add_space(4.);
        let label = format!("Open {name} chat");
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)), Sense::hover());
        let mut line = ui.new_child(UiBuilder::new().id_salt(("comparison-open", name)).max_rect(row.with_min_x(row.left() - 8.)));
        if TextButton::new(ButtonKind::Ghost, &label)
            .icon(Icon::MessageSquare)
            .show(&mut line, p)
            .clicked()
        {
            return role.agent_id.clone();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_activity_formats_running_agent_states_cleanly() {
        let mut activity = Activity::default();
        assert_eq!(live_activity(&activity), None);
        activity.doing = Some(Doing::Thinking);
        assert_eq!(live_activity(&activity).as_deref(), Some("Thinking…"));
        activity.doing = Some(Doing::Writing);
        assert_eq!(live_activity(&activity).as_deref(), Some("Writing answer…"));
        activity.doing = Some(Doing::Tool("Read".into()));
        assert_eq!(live_activity(&activity).as_deref(), Some("Using Read…"));
    }
}
