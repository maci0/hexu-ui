use crate::display::{SUMMARY_LENGTH, single_line_summary};
use crate::protocol::{ProviderSubagentDescriptor, ToolCallDetail};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::state_color;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, paint_status_indicator, paint_truncated_text, tooltip,
};
use egui::{Align, Layout, Margin, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

/// A provider subagent linked to a tool call, either from the live subagent list or from a child
/// session ID recorded on the call itself.
pub(in crate::ui) enum LinkedSubagent<'a> {
    Descriptor(&'a ProviderSubagentDescriptor),
    SessionId(&'a str),
}

impl<'a> LinkedSubagent<'a> {
    pub(in crate::ui) fn id(&self) -> &'a str {
        match self {
            Self::Descriptor(desc) => &desc.id,
            Self::SessionId(id) => id,
        }
    }
}

/// Provider subagents started by `call_id` or referenced by `detail.child_session_id` or internal
/// subagent tool arguments/outputs (e.g. `send_message`, `SendMessage`, `send_input`, `wait_agent`,
/// `close_agent`, `TaskOutput`, `manage_subagents`).
pub(in crate::ui) fn linked_subagents<'a>(
    provider_subagents: &'a [ProviderSubagentDescriptor],
    call_id: &str,
    name: &str,
    detail: Option<&'a ToolCallDetail>,
) -> Vec<LinkedSubagent<'a>> {
    let child_session_id = detail
        .and_then(|d| d.child_session_id.as_deref())
        .filter(|id| !id.is_empty());
    if provider_subagents.is_empty() {
        return child_session_id.map(LinkedSubagent::SessionId).into_iter().collect();
    }
    let is_sub_agent = detail.is_some_and(|d| d.kind == "sub_agent")
        || crate::subagents::classify_internal_subagent_call(name, detail).is_some();
    let referenced_ids = crate::subagents::referenced_subagent_ids(name, detail);
    let referenced_names = crate::subagents::referenced_swarm_names(name, detail);
    let mut found = Vec::new();
    for desc in provider_subagents {
        let matches_session = child_session_id == Some(desc.id.as_str())
            || referenced_ids.iter().any(|id| *id == desc.id);
        let matches_call = !call_id.is_empty()
            && (desc.tool_call_id.as_deref() == Some(call_id)
                || (is_sub_agent && desc.id == call_id));
        let matches_swarm_name = !referenced_names.is_empty()
            && desc.title.as_deref().map(str::trim).is_some_and(|title| {
                referenced_names.iter().any(|wanted| {
                    title.eq_ignore_ascii_case(wanted)
                        || title
                            .strip_prefix(wanted)
                            .and_then(|rest| rest.strip_prefix('-'))
                            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
                })
            });
        if (matches_session || matches_call || matches_swarm_name)
            && !found.iter().any(|item: &LinkedSubagent<'_>| item.id() == desc.id)
        {
            found.push(LinkedSubagent::Descriptor(desc));
        }
    }
    if let Some(child_id) = child_session_id
        && !found.iter().any(|item| item.id() == child_id)
    {
        found.push(LinkedSubagent::SessionId(child_id));
    }
    found
}

/// Fallback prompt/subtitle taken from a single linked subagent when the tool call has none.
pub(in crate::ui) fn linked_subagent_description<'a>(
    linked: &[LinkedSubagent<'a>],
    detail: Option<&ToolCallDetail>,
) -> Option<&'a str> {
    if detail
        .and_then(|d| d.description.as_deref())
        .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    match linked {
        [LinkedSubagent::Descriptor(desc)] => desc
            .description
            .as_deref()
            .or(desc.subtitle.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// Shows buttons to open the provider subagents linked to a tool call. Returns the clicked ID.
pub(in crate::ui) fn show_linked_subagents(
    ui: &mut Ui,
    p: &Palette,
    anim_time: f64,
    linked: &[LinkedSubagent<'_>],
    row_label: &str,
) -> Option<String> {
    let mut open_id = None;
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            let row_h = ui_row(CONTROL_HEIGHT);
            for item in linked {
                let avail_w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::hover());
                let cy = rect.center().y;
                let mut button_label = "Open subagent";
                let mut title_text: Option<String> = None;
                let mut meta_text: Option<(String, egui::Color32)> = None;
                let mut dot_status = None;
                if let LinkedSubagent::Descriptor(desc) = item {
                    dot_status = Some(desc.agent_status());
                    let title = desc.display_title();
                    let explicit_title = desc
                        .title
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|t| !t.is_empty());
                    let show_title = linked.len() > 1
                        || desc.is_swarm()
                        || (explicit_title && title != row_label && title != desc.id);
                    if show_title {
                        title_text = Some(single_line_summary(title, SUMMARY_LENGTH));
                    }
                    if desc.is_swarm() {
                        button_label = "Open worker";
                        let meta = match desc.swarm_model() {
                            Some(model) => format!("{} · {}", desc.state_label(), model),
                            None => desc.state_label().to_owned(),
                        };
                        let meta_color = state_color(p, desc.agent_status(), p.surface1);
                        meta_text = Some((meta, meta_color));
                    }
                }
                let button = TextButton::new(ButtonKind::Secondary, button_label);
                let btn_w = button.width(ui);
                let mut x = rect.left();
                if let Some(status) = dot_status {
                    paint_status_indicator(
                        ui.painter(),
                        Pos2::new(x + 7.0, cy),
                        status,
                        p,
                        anim_time,
                    );
                    x += 22.0;
                }
                let text_right = (rect.right() - btn_w - 8.0).max(x);
                let mut truncated = false;
                if let Some(ref title) = title_text {
                    let font = ui_font(Weight::Medium, 13.0);
                    let room = (text_right - x).max(0.0);
                    let full_w = crate::ui::widgets::cached_no_wrap_galley(
                        ui.painter(),
                        title,
                        font.clone(),
                        p.foreground,
                    )
                    .size()
                    .x;
                    // Leave room for swarm metadata when both are present.
                    let title_room = if meta_text.is_some() && room > 100.0 {
                        room.min((room * 0.55).max(full_w.min(room - 60.0)))
                    } else {
                        room
                    };
                    let painted_w = paint_truncated_text(
                        ui.painter(),
                        x,
                        cy,
                        title_room,
                        title,
                        font,
                        p.foreground,
                    );
                    if full_w > title_room + 0.5 {
                        truncated = true;
                    }
                    if painted_w > 0.0 {
                        x += painted_w + 8.0;
                    }
                }
                if let Some((ref meta, meta_color)) = meta_text {
                    let meta_font = ui_font(Weight::Regular, 12.0);
                    let room = (text_right - x).max(0.0);
                    let full_w = crate::ui::widgets::cached_no_wrap_galley(
                        ui.painter(),
                        meta,
                        meta_font.clone(),
                        meta_color,
                    )
                    .size()
                    .x;
                    if room > 12.0 {
                        let painted_w = paint_truncated_text(
                            ui.painter(),
                            x,
                            cy,
                            room,
                            meta,
                            meta_font,
                            meta_color,
                        );
                        if full_w > room + 0.5 {
                            truncated = true;
                        }
                        if painted_w > 0.0 {
                            x += painted_w + 8.0;
                        }
                    } else {
                        truncated = true;
                    }
                }
                let btn_left = if linked.len() > 1 {
                    (rect.right() - btn_w).max(rect.left())
                } else {
                    x.min((rect.right() - btn_w).max(rect.left()))
                };
                let btn_rect = Rect::from_min_max(
                    Pos2::new(btn_left, rect.top()),
                    Pos2::new(rect.right().max(btn_left + btn_w), rect.bottom()),
                );
                let mut btn_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(btn_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                if button.show(&mut btn_ui, p).clicked() {
                    open_id = Some(item.id().to_owned());
                }
                if truncated {
                    let tip = match (&title_text, &meta_text) {
                        (Some(title), Some((meta, _))) => format!("{title} · {meta}"),
                        (Some(title), None) => title.clone(),
                        (None, Some((meta, _))) => meta.clone(),
                        (None, None) => String::new(),
                    };
                    if !tip.is_empty() {
                        tooltip(resp, p, &tip, None);
                    }
                }
            }
        });
    open_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_subagents_match_by_tool_call_id_and_child_session_id() {
        let codex = ProviderSubagentDescriptor {
            id: "thread-1".into(),
            tool_call_id: Some("call-1".into()),
            title: Some("Sub-agent".into()),
            ..Default::default()
        };
        let second = ProviderSubagentDescriptor {
            id: "thread-2".into(),
            tool_call_id: Some("call-1".into()),
            title: Some("Explorer".into()),
            ..Default::default()
        };
        let opencode = ProviderSubagentDescriptor {
            id: "ses-child".into(),
            tool_call_id: Some("call-oc".into()),
            ..Default::default()
        };
        let list = [codex, second, opencode];

        let detail = ToolCallDetail { kind: "sub_agent".into(), ..Default::default() };
        let ids: Vec<_> = linked_subagents(&list, "call-1", "Sub-agent", Some(&detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-1", "thread-2"]);

        let oc_detail = ToolCallDetail {
            kind: "sub_agent".into(),
            child_session_id: Some("ses-child".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-oc", "Task", Some(&oc_detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["ses-child"]);

        let fallback_detail = ToolCallDetail {
            kind: "sub_agent".into(),
            child_session_id: Some("ses-unlisted".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-other", "Task", Some(&fallback_detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["ses-unlisted"]);
        let links = linked_subagents(&[], "call-other", "Task", Some(&fallback_detail));
        assert!(matches!(links.as_slice(), [LinkedSubagent::SessionId("ses-unlisted")]));

        // Follow-up message and control calls link to active descriptors by referenced ID.
        let agy_send = ToolCallDetail {
            kind: "plain_text".into(),
            label: Some("To thread-2".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-msg", "send_message", Some(&agy_send))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-2"]);

        let codex_send = ToolCallDetail {
            kind: "unknown".into(),
            input: Some(serde_json::json!({ "thread_id": "thread-1", "message": "Status?" }).into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-inp", "send_input", Some(&codex_send))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-1"]);
    }

    #[test]
    fn linked_subagents_strip_keeps_action_button_inside_narrow_bounds() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(280.0, 120.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let desc = ProviderSubagentDescriptor {
            id: "worker-1".into(),
            title: Some("Very long swarm worker name that would overflow a narrow details panel".into()),
            status: "running".into(),
            subtitle: Some("Swarm: Review · working · Gemini 2.5 Pro Preview".into()),
            ..Default::default()
        };
        let linked = [LinkedSubagent::Descriptor(&desc)];
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                show_linked_subagents(ui, &p, 0.0, &linked, "Swarm");
            },
        );
        out.textures_delta.clear();
        let mut saw_button = false;
        for clipped in &out.shapes {
            if let egui::Shape::Text(text) = &clipped.shape {
                if text.galley.text() == "Open worker" {
                    saw_button = true;
                }
                let right = text.pos.x + text.galley.size().x;
                assert!(
                    right <= screen.right() + 1.0,
                    "text {:?} overflowed narrow strip: right={right} > {}",
                    text.galley.text(),
                    screen.right()
                );
            }
        }
        assert!(saw_button, "Open worker button must remain visible on narrow width");
    }
}
