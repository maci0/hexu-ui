//! The pills above the message box that link an agent to the subagents it started and back.

use crate::display::{plural, relative_time};
use crate::motion;
use crate::icons::Icon;
use crate::protocol::{AgentStatus, ProviderSubagentDescriptor};
use crate::state::AppState;
use crate::subagents::parent_id;
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, IconButton, MENU_SEPARATOR_HEIGHT, MenuRow, cached_no_wrap_galley, hover_fill,
    menu_row, menu_row_height, menu_separator, paint_cached_text, paint_hover, paint_icon,
    paint_selection, paint_status_indicator, pointer_in, row_galley_top, selected_fill,
    text_tooltip, tooltip, truncated_galley,
};
use egui::{
    Align2, Color32, CornerRadius, Pos2, PopupCloseBehavior, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo,
};
use crate::win2k;
use fastframe_fonts::Weight;

const PAD: f32 = 10.0;
const MARK: f32 = 14.0;
const MARK_GAP: f32 = 6.0;
const PART_GAP: f32 = 10.0;
const MAX_TITLE: f32 = 240.0;
const MENU_WIDTH: f32 = 340.0;
pub const ARCHIVE_FINISHED: &str = "Archive finished subagents";

#[derive(Clone, Copy)]
pub enum Mark {
    Icon(Icon),
    Tinted(Icon, egui::Color32),
    Status(AgentStatus),
}

impl Mark {
    /// The width it is drawn in. A dot is smaller than the icons and the rings around it.
    fn width(self) -> f32 {
        match self {
            // Every state has an icon there.
            Self::Status(_) if win2k::is_active() => 16.0,
            Self::Status(AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Unread | AgentStatus::Idle) => 8.0,
            _ => icon_px(MARK),
        }
    }
}

pub enum Link {
    Open(String),
    Archive(String),
    Detach(String),
    /// Archives the finished subagents of this agent.
    ArchiveFinished(String),
    OpenProvider { parent_id: String, id: String },
    ArchiveProvider { parent_id: String, id: String },
}

/// Shows links to the parent and children of agent `id`.
pub fn show_agent_links(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
) -> Option<Link> {
    let parent = state
        .agents
        .get(id)
        .and_then(|a| parent_id(&a.snapshot))
        .and_then(|parent| state.agents.get(parent));
    let children = state.subagents.of(id);
    let provider_children = state.provider_subagents_of(id);
    if parent.is_none() && children.is_empty() && provider_children.is_empty() {
        return None;
    }
    let mut link = None;
    if let Some(parent) = parent {
        let id = parent.snapshot.id.as_str();
        let title = parent.snapshot.display_title();
        let parts = [
            (Mark::Icon(Icon::ArrowLeft), String::new()),
            (Mark::Status(state.agent_status(id)), title.to_owned()),
        ];
        let resp = pill(ui, state, p, &parts, false);
        let tip = format!("Back to {title}");
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &tip));
        if tooltip(resp, p, &tip, None).clicked() {
            link = Some(Link::Open(id.to_owned()));
        }
    }
    if !children.is_empty() || !provider_children.is_empty() {
        show_children(ui, state, p, id, &mut link);
    }
    link
}

fn show_children(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parent_id: &str,
    link: &mut Option<Link>,
) {
    let children = state.subagents.of(parent_id);
    let provider_children = state.provider_subagents_of(parent_id);
    let popup_id = ui.make_persistent_id(("subagents", parent_id));
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let total = children.len() + provider_children.len();
    let mut statuses: Vec<_> = children.iter().map(|id| state.agent_status(id)).collect();
    statuses.extend(provider_children.iter().map(ProviderSubagentDescriptor::agent_status));
    let pending = state.pending_subagent_count(parent_id);
    let name = plural(total, "subagent");
    let busy = busy_parts(&statuses);
    let mut parts = vec![(Mark::Icon(Icon::Bot), name.clone())];
    parts.extend(busy.iter().map(|(s, text)| (Mark::Status(*s), text.clone())));
    if pending > 0 {
        parts.push((Mark::Icon(Icon::Archive), format!("{pending} archiving")));
    }
    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronUp };
    parts.push((Mark::Icon(chevron), String::new()));
    let resp = pill(ui, state, p, &parts, open);
    resp.widget_info(|| {
        let mut label = name.clone();
        for (_, text) in &busy {
            label.push_str(", ");
            label.push_str(text);
        }
        if pending > 0 {
            label.push_str(&format!(", {pending} archiving"));
        }
        WidgetInfo::labeled(egui::Role::ComboBox, true, label)
    });
    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let available = (ui.ctx().content_rect().width() - 24.0).max(1.0);
            ui.set_width(ui_row(MENU_WIDTH).min(available));
            ui.spacing_mut().item_spacing.y = 0.0;
            // The menu grows upwards, so the rows below stay in place when this one appears.
            if state.has_finished_subagents(parent_id) {
                let icon = Some(Icon::Archive);
                let row = MenuRow { icon, label: ARCHIVE_FINISHED, danger: true, ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    *link = Some(Link::ArchiveFinished(parent_id.to_owned()));
                }
                menu_separator(ui, p);
            }
            let row_h = menu_row_height();
            let screen_h = ui.ctx().content_rect().height();
            let min_h = ui_row(160.0).min((screen_h - 48.0).max(row_h * 2.0));
            let max_h = (screen_h - 120.0).clamp(min_h, ui_row(360.0));
            let has_sep = !children.is_empty() && !provider_children.is_empty();
            let swarm_title = (!provider_children.is_empty())
                .then(|| crate::subagents::swarm_title_of(provider_children))
                .flatten();
            let provider_tree = if provider_children.is_empty() {
                Vec::new()
            } else {
                crate::subagents::order_provider_subagents_tree(provider_children)
            };
            let header_h = ui_row(22.0);
            egui::ScrollArea::vertical()
                .id_salt(("subagents_list", parent_id))
                .max_height(max_h)
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut y = 0.0;
                    // Hexu subagents (newest first).
                    let child_count = children.len();
                    if child_count > 0 {
                        let first = ((viewport.top() - y) / row_h).floor().max(0.0) as usize;
                        let last = (((viewport.bottom() - y) / row_h).ceil().max(0.0) as usize)
                            .min(child_count);
                        let skipped_top = first.min(child_count);
                        if skipped_top > 0 {
                            ui.add_space(skipped_top as f32 * row_h);
                        }
                        for idx in first.min(last)..last {
                            let id = &children[child_count - 1 - idx];
                            if !state.agents.contains_key(id) {
                                ui.add_space(row_h);
                                continue;
                            }
                            if let Some(picked) = child_row(ui, state, p, id) {
                                if matches!(picked, Link::Open(_) | Link::Detach(_)) {
                                    ui.close();
                                }
                                *link = Some(picked);
                            }
                        }
                        let rendered_end = last.max(skipped_top);
                        if rendered_end < child_count {
                            ui.add_space((child_count - rendered_end) as f32 * row_h);
                        }
                        y += child_count as f32 * row_h;
                    }
                    if has_sep {
                        if y + MENU_SEPARATOR_HEIGHT >= viewport.top() && y <= viewport.bottom() {
                            menu_separator(ui, p);
                        } else {
                            ui.add_space(MENU_SEPARATOR_HEIGHT);
                        }
                        y += MENU_SEPARATOR_HEIGHT;
                    }
                    if let Some(swarm_title) = swarm_title {
                        if y + header_h >= viewport.top() && y <= viewport.bottom() {
                            let size = Vec2::new(ui.available_width(), header_h);
                            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
                            let heading = format!("Swarm: {swarm_title}");
                            let room = (rect.width() - 16.0).max(0.0);
                            let galley = truncated_galley(
                                ui.painter(),
                                &heading,
                                ui_font(Weight::Medium, 11.0),
                                Color32::PLACEHOLDER,
                                room,
                            );
                            let elided = galley.elided || room <= 8.0;
                            if room > 8.0 {
                                let top = row_galley_top(ui.painter(), rect.center().y, &galley);
                                ui.painter().galley(
                                    Pos2::new(rect.left() + 8.0, top),
                                    galley,
                                    p.foreground_muted,
                                );
                            }
                            if elided {
                                tooltip(resp, p, &heading, None);
                            }
                        } else {
                            ui.add_space(header_h);
                        }
                        y += header_h;
                    }
                    let provider_count = provider_tree.len();
                    if provider_count > 0 {
                        let first = ((viewport.top() - y) / row_h).floor().max(0.0) as usize;
                        let last = (((viewport.bottom() - y) / row_h).ceil().max(0.0) as usize)
                            .min(provider_count);
                        let skipped_top = first.min(provider_count);
                        if skipped_top > 0 {
                            ui.add_space(skipped_top as f32 * row_h);
                        }
                        for &(depth, desc) in &provider_tree[first.min(last)..last] {
                            if let Some(picked) =
                                provider_child_row_indented(ui, state, p, desc, depth)
                            {
                                if matches!(picked, Link::OpenProvider { .. }) {
                                    ui.close();
                                }
                                *link = Some(picked);
                            }
                        }
                        let rendered_end = last.max(skipped_top);
                        if rendered_end < provider_count {
                            ui.add_space((provider_count - rendered_end) as f32 * row_h);
                        }
                    }
                });
        });
    if !open {
        tooltip(resp, p, "Show subagents", None);
    }
}

/// How many agents wait, failed or work, the most urgent first. Empty when all of them are done.
pub fn busy_parts(statuses: &[AgentStatus]) -> Vec<(AgentStatus, String)> {
    [
        (AgentStatus::NeedsInput, "needs input", "need input"),
        (AgentStatus::Failed, "failed", "failed"),
        (AgentStatus::RateLimited, "rate limited", "rate limited"),
        (AgentStatus::Running, "working", "working"),
    ]
    .into_iter()
    .filter_map(|(status, one, many)| {
        let count = statuses.iter().filter(|s| **s == status).count();
        let text = if count == 1 { one } else { many };
        (count > 0).then(|| (status, format!("{count} {text}")))
    })
    .collect()
}

/// A bordered button around marks with their texts.
pub fn pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
) -> Response {
    pill_with_sense(ui, state, p, parts, open, Sense::click())
}

pub fn draggable_pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
) -> Response {
    pill_with_sense(ui, state, p, parts, open, Sense::click_and_drag())
}

fn pill_with_sense(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
    sense: Sense,
) -> Response {
    let font = ui_font(Weight::Regular, 12.0);
    let max_title = ui_row(MAX_TITLE);
    let gaps = PART_GAP * parts.len().saturating_sub(1) as f32;
    let non_empty = parts.iter().filter(|(_, text)| !text.is_empty()).count();
    let per_part_max = if non_empty > 0
        && ui.max_rect().width().is_finite()
        && ui.max_rect().width() > 0.0
    {
        let marks_w: f32 = parts.iter().map(|(mark, _)| mark.width()).sum();
        let room = (ui.max_rect().width() - 2.0 * PAD - marks_w - gaps - MARK_GAP * non_empty as f32)
            .max(24.0);
        max_title.min((room / non_empty as f32).max(24.0))
    } else {
        max_title
    };
    let texts: Vec<_> = parts
        .iter()
        .map(|(_, text)| {
            let color = egui::Color32::PLACEHOLDER;
            (!text.is_empty())
                .then(|| truncated_galley(ui.painter(), text, font.clone(), color, per_part_max))
        })
        .collect();
    let widths: Vec<f32> = parts
        .iter()
        .zip(&texts)
        .map(|((mark, _), text)| {
            mark.width() + text.as_ref().map_or(0.0, |g| MARK_GAP + g.size().x)
        })
        .collect();
    let (rect, resp, color, pill_p, fill) =
        pill_frame_with_sense_colors(ui, p, gaps + widths.iter().sum::<f32>(), open, sense);
    let cy = rect.center().y;
    let mut x = rect.left();
    for (((mark, _), text), width) in parts.iter().zip(texts).zip(widths) {
        let at = Pos2::new(x + mark.width() * 0.5, cy);
        match *mark {
            Mark::Icon(icon) => paint_icon(ui, icon, at, MARK, color),
            Mark::Tinted(icon, tint) => {
                paint_icon(ui, icon, at, MARK, pill_p.status_text(tint, fill));
            }
            Mark::Status(status) => {
                paint_status_indicator(ui.painter(), at, status, &pill_p, state.anim_time());
            }
        }
        if let Some(text) = text {
            let at = Pos2::new(x + mark.width() + MARK_GAP, row_galley_top(ui.painter(), cy, &text));
            ui.painter().galley_with_override_text_color(at, text, color);
        }
        x += width + PART_GAP;
    }
    resp
}

/// The border and fill of a pill whose content is `width` wide. Returns where the content goes and
/// the colour of its text.
pub fn pill_frame(ui: &mut Ui, p: &Palette, width: f32, open: bool) -> (Rect, Response, egui::Color32) {
    let (rect, resp, color, _, _) = pill_frame_with_sense_colors(ui, p, width, open, Sense::click());
    (rect, resp, color)
}

fn pill_frame_with_sense_colors(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    open: bool,
    sense: Sense,
) -> (Rect, Response, egui::Color32, Palette, egui::Color32) {
    let size = Vec2::new((2.0 * PAD + width).ceil(), ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    crate::render_cache::record_widget(&resp);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pressed = resp.is_pointer_button_down_on();
    let hot = resp.hovered() || resp.has_focus() || open || pressed;
    let glow = motion::hover(resp.id, hot);
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same((rect.height() * 0.5).round() as u8)
    };
    let fill = if pressed {
        p.surface1.blend(selected_fill(p))
    } else {
        p.surface1.blend(hover_fill(p).gamma_multiply(glow))
    };
    if let Some(g) = p.glass {
        let style = if open || pressed {
            super::glass::GlassStyle::Pill
        } else {
            super::glass::GlassStyle::SecondaryButton
        };
        super::glass::paint_glass_control(
            ui.painter(),
            rect,
            f32::from(radius.nw),
            p,
            g,
            style,
            fill,
            glow,
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, p.border_focus),
                StrokeKind::Inside,
            );
        }
    } else {
        let stroke = Stroke::new(1.0, if resp.has_focus() { p.border_focus } else { p.border_accent });
        ui.painter().rect(rect, radius, fill, stroke, StrokeKind::Inside);
    }
    let pill_p = p.in_row_on(pressed, fill);
    let color = if hot { pill_p.foreground } else { pill_p.foreground_muted };
    (rect.shrink2(Vec2::new(PAD, 0.0)), resp, color, pill_p, fill)
}

pub(super) fn paint_archiving(ui: &Ui, p: &Palette, at: Pos2) -> f32 {
    let label = paint_cached_text(
        ui.painter(),
        at,
        Align2::RIGHT_CENTER,
        "Archiving",
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    label.width() + 10.0
}

/// The color for the word that names the state of a subagent, on the opaque `under`.
pub(super) fn state_color(p: &Palette, status: AgentStatus, under: Color32) -> Color32 {
    let color = match status {
        AgentStatus::Running => p.dot_running,
        AgentStatus::Failed => p.dot_danger,
        AgentStatus::RateLimited => p.dot_rate_limit,
        _ => p.foreground_muted,
    };
    p.status_text(color, under)
}

fn now_secs(state: &AppState) -> i64 {
    if state.frame_now_secs > 0 {
        state.frame_now_secs
    } else {
        jiff::Timestamp::now().as_second()
    }
}

fn row_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(5)
    }
}

pub fn child_row(ui: &mut Ui, state: &AppState, p: &Palette, id: &str) -> Option<Link> {
    let entry = state.agents.get(id)?;
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let archive_id = resp.id.with("archive");
    let detach_id = resp.id.with("detach");
    let action_focused = ui.memory(|m| m.has_focus(archive_id) || m.has_focus(detach_id));
    let hovered = resp.has_focus() || action_focused || pointer_in(ui, rect);
    let radius = row_radius(p);
    paint_hover(ui, p, resp.id, rect, radius, hovered);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            radius,
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
    let cy = rect.center().y;
    let mark_at = Pos2::new(rect.left() + 15.0, cy);
    let status = state.agent_status(id);
    paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());
    let mut right = rect.right() - 8.0;
    let mut archive = false;
    let mut detach = false;
    let mut action_hovered = false;
    let progress = entry.snapshot.progress();
    let left = rect.left() + 30.0;
    if state.is_archiving_subagent(id, None) {
        right -= paint_archiving(ui, p, Pos2::new(right, cy));
    } else if hovered {
        let archive_resp = IconButton::new(Icon::Archive, "Archive")
            .small()
            .danger()
            .show_at(ui, p, Pos2::new(right - 6.0, cy), archive_id);
        action_hovered |= archive_resp.hovered();
        archive = archive_resp.clicked();
        right -= 26.0;
        if state.can_detach_subagent(id) {
            let detach_resp = IconButton::new(Icon::ExternalLink, "Detach into own tab")
                .small()
                .show_at(ui, p, Pos2::new(right - 6.0, cy), detach_id);
            action_hovered |= detach_resp.hovered();
            detach = detach_resp.clicked();
            right -= 26.0;
        }
    } else if let Some(prog) = progress.as_ref().filter(|prog| {
        status == AgentStatus::Running || prog.percent < 100
    }) {
        let text = format!("{}%", prog.percent);
        let font = ui_font(Weight::Medium, 11.0);
        let galley = cached_no_wrap_galley(ui.painter(), &text, font, Color32::PLACEHOLDER);
        let w = galley.size().x;
        if right - left >= w + ui_row(48.0) {
            let raw = if prog.percent >= 100 { p.dot_success } else { p.dot_running };
            let color = p.status_text(raw, p.surface1);
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter().galley(Pos2::new(right - w, top), galley, color);
            right -= w + 10.0;
        }
    } else if let Some(secs) = entry.updated_secs {
        let text = relative_time(secs, now_secs(state));
        let font = ui_font(Weight::Regular, 12.0);
        let galley = cached_no_wrap_galley(ui.painter(), &text, font, Color32::PLACEHOLDER);
        let w = galley.size().x;
        if right - left >= w + ui_row(48.0) {
            let top = row_galley_top(ui.painter(), cy, &galley);
            ui.painter()
                .galley(Pos2::new(right - w, top), galley, p.foreground_extra_muted);
            right -= w + 10.0;
        }
    }
    let title = entry.snapshot.display_title();
    let room = (right - left).max(0.0);
    let title_galley = truncated_galley(
        ui.painter(),
        title,
        ui_font(Weight::Regular, 13.0),
        Color32::PLACEHOLDER,
        room,
    );
    let elided = title_galley.elided || room <= 8.0;
    if room > 8.0 && !title.is_empty() {
        let top = row_galley_top(ui.painter(), cy, &title_galley);
        ui.painter().galley(Pos2::new(left, top), title_galley, p.foreground);
    }
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, title));
    if !action_hovered {
        if let Some(prog) = progress.as_ref() {
            let status_text = prog.status.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let tip = match status_text {
                Some(status) => format!("{title}\n{status}: {}%", prog.percent),
                None => format!("{title}\n{}% complete", prog.percent),
            };
            text_tooltip(resp.clone(), p, &tip, ui_font(Weight::Regular, 12.0));
        } else if elided {
            tooltip(resp.clone(), p, title, None);
        }
    }
    if archive {
        Some(Link::Archive(id.to_owned()))
    } else if detach {
        Some(Link::Detach(id.to_owned()))
    } else {
        resp.clicked().then(|| Link::Open(id.to_owned()))
    }
}

/// A provider-owned subagent (e.g. Antigravity subagent or swarm worker) in a list.
pub fn provider_child_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    desc: &ProviderSubagentDescriptor,
) -> Option<Link> {
    let depth = usize::from(desc.parent_subagent_id.as_deref().is_some_and(|s| !s.is_empty()));
    provider_child_row_indented(ui, state, p, desc, depth)
}

/// Renders a provider-owned subagent or swarm worker row at nesting `depth`.
pub fn provider_child_row_indented(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    desc: &ProviderSubagentDescriptor,
    depth: usize,
) -> Option<Link> {
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    crate::render_cache::record_widget(&resp);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let archive_id = resp.id.with("archive");
    let archive_focused = ui.memory(|m| m.has_focus(archive_id));
    let hovered = resp.has_focus() || archive_focused || pointer_in(ui, rect);
    let selected = state.viewing_provider_subagent.as_ref().is_some_and(|(parent, sub)| {
        parent == &desc.parent_agent_id && sub == &desc.id
    });
    let radius = row_radius(p);
    if selected {
        paint_selection(ui.painter(), p, rect, radius.nw, selected_fill(p));
    } else {
        paint_hover(ui, p, resp.id, rect, radius, hovered);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            radius,
            Stroke::new(1.0, p.border_focus),
            StrokeKind::Inside,
        );
    }
    let under = if selected { p.surface1.blend(selected_fill(p)) } else { p.surface1 };
    let p = &p.in_row_on(selected, under);
    let cy = rect.center().y;
    let indent = (depth.min(4) as f32) * 12.0;
    let mark_at = Pos2::new(rect.left() + 15.0 + indent, cy);
    let left = rect.left() + 30.0 + indent;
    let status = desc.agent_status();
    let state_label = desc.state_label();
    paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());
    let mut right = rect.right() - 8.0;
    let mut archive = false;
    let mut action_hovered = false;
    // The daemon refuses to archive one that is still running.
    let can_archive = status != AgentStatus::Running;
    if state.is_archiving_subagent(&desc.id, Some(&desc.parent_agent_id)) {
        right -= paint_archiving(ui, p, Pos2::new(right, cy));
    } else if hovered && can_archive {
        let archive_resp = IconButton::new(Icon::Archive, "Archive")
            .small()
            .danger()
            .show_at(ui, p, Pos2::new(right - 6.0, cy), archive_id);
        action_hovered = archive_resp.hovered();
        archive = archive_resp.clicked();
        right -= 26.0;
    } else {
        if right - left >= ui_row(160.0)
            && let Ok(ts) = desc.updated_at.parse::<jiff::Timestamp>()
        {
            let text = relative_time(ts.as_second(), now_secs(state));
            let font = ui_font(Weight::Regular, 12.0);
            let at = Pos2::new(right, cy);
            let color = p.foreground_extra_muted;
            let painted = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font, color);
            right -= painted.width() + 8.0;
        }
        let trailing_tag: std::borrow::Cow<'_, str> = if desc.is_swarm() {
            std::borrow::Cow::Borrowed(state_label)
        } else if desc.provider.trim().is_empty() {
            std::borrow::Cow::Borrowed("Internal")
        } else {
            crate::display::provider_label_cow(desc.provider.trim())
        };
        let tag_color = if desc.is_swarm() { state_color(p, status, under) } else { p.foreground_extra_muted };
        let font = ui_font(Weight::Medium, 11.0);
        let tag_galley = cached_no_wrap_galley(
            ui.painter(),
            trailing_tag.as_ref(),
            font.clone(),
            Color32::PLACEHOLDER,
        );
        if right - left >= tag_galley.size().x + ui_row(44.0) {
            let tag_w = tag_galley.size().x;
            let top = row_galley_top(ui.painter(), cy, &tag_galley);
            ui.painter()
                .galley(Pos2::new(right - tag_w, top), tag_galley, tag_color);
            right -= tag_w + 8.0;
        }
    }
    let title = desc.display_title();
    let room = (right - left).max(0.0);
    let title_galley = truncated_galley(
        ui.painter(),
        title,
        ui_font(if selected { Weight::Medium } else { Weight::Regular }, 13.0),
        Color32::PLACEHOLDER,
        room,
    );
    let elided = title_galley.elided || room <= 8.0;
    if room > 8.0 && !title.is_empty() {
        let top = row_galley_top(ui.painter(), cy, &title_galley);
        ui.painter().galley(Pos2::new(left, top), title_galley, p.foreground);
    }
    // The row names the state of a worker itself, and its list the swarm.
    let about = if desc.is_swarm() { desc.swarm_model() } else { desc.subtitle.as_deref() };
    let tip = match (
        about.map(str::trim).filter(|s| !s.is_empty()),
        desc.description.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(sub), Some(body)) if body != sub => Some(format!("{sub}\n{body}")),
        (Some(sub), _) => Some(sub.to_owned()),
        (None, Some(body)) => Some(body.to_owned()),
        (None, None) => None,
    };
    let tip = match (elided, tip) {
        (true, Some(rest)) if !rest.starts_with(title) => Some(format!("{title}\n{rest}")),
        (true, None) => Some(title.to_owned()),
        (_, rest) => rest,
    };
    let resp = match tip {
        Some(tip) if !action_hovered => {
            text_tooltip(resp, p, &tip, ui_font(Weight::Regular, 12.0))
        }
        _ => resp,
    };
    let spoken = {
        let kind = if desc.is_swarm() {
            std::borrow::Cow::Borrowed("swarm worker")
        } else if desc.provider.trim().is_empty() {
            std::borrow::Cow::Borrowed("internal subagent")
        } else {
            std::borrow::Cow::Owned(format!(
                "{} subagent",
                crate::display::provider_label_cow(desc.provider.trim())
            ))
        };
        match desc.swarm_model() {
            Some(model) => format!("{title} ({kind}, {state_label}, {model})"),
            None => format!("{title} ({kind}, {state_label})"),
        }
    };
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &spoken));
    if archive {
        Some(Link::ArchiveProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    } else {
        resp.clicked().then(|| Link::OpenProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentEntry;
    use crate::ui::composer::show_composer;
    use crate::ui::overview::{is_shown, show_overview};
    use crate::ui::tests::test_ctx_and_state;

    /// Clicks the text `label` of what `show` draws. Returns whether it is there.
    fn click(ctx: &egui::Context, label: &str, mut show: impl FnMut(&mut Ui)) -> bool {
        let mut frame = |events: Vec<egui::Event>| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 800.0)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = ctx.run_ui(input, &mut show);
            out.textures_delta.clear();
            out.shapes.into_iter().find_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        // A menu is measured before it is shown.
        let Some(at) = (0..3).filter_map(|_| frame(Vec::new())).last() else {
            return false;
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        true
    }

    #[test]
    fn the_menu_and_the_card_archive_finished_subagents() {
        let (ctx, mut state) = test_ctx_and_state();
        for (id, parent, status) in
            [("main", "", "idle"), ("done", "main", "idle"), ("busy", "main", "running")]
        {
            let snapshot = serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "cwd": "/w", "status": status,
                "labels": {"paseo.parent-agent-id": parent}
            }))
            .unwrap();
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.rebuild_sorted_agents();
        state.select_agent("main".into());

        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());

        let p = state.palette;
        let mut picked = None;
        let mut pills = |ui: &mut Ui| {
            ui.add_space(600.0);
            if let Some(link) = show_agent_links(ui, &state, &p, "main") {
                picked = Some(link);
            }
        };
        assert!(!click(&ctx, ARCHIVE_FINISHED, &mut pills));
        assert!(click(&ctx, "2 subagents", &mut pills));
        assert!(click(&ctx, ARCHIVE_FINISHED, &mut pills));
        assert!(matches!(picked, Some(Link::ArchiveFinished(id)) if id == "main"));

        let (ctx, _) = test_ctx_and_state();
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
        assert!(click(&ctx, ARCHIVE_FINISHED, |ui| show_overview(ui, &mut state, view)));
        assert!(std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
            command,
            crate::client::UiCommand::Archive(crate::client::ArchiveTarget::Agent(id))
                if id == "done"
        )));
        assert_eq!(state.subagents.of("main").len(), 2);
        assert!(!click(&ctx, ARCHIVE_FINISHED, |ui| show_overview(ui, &mut state, view)));

        let (ctx, _) = test_ctx_and_state();
        let mut composer = |ui: &mut Ui| {
            assert!(is_shown(&state, ui.available_width()));
            egui::Panel::bottom("test_composer").show(ui, |ui| show_composer(ui, &mut state));
        };
        assert!(click(&ctx, "2 subagents", &mut composer));
        assert!(click(&ctx, "busy", &mut composer));
        assert_eq!(state.selected_agent_id.as_deref(), Some("busy"));
    }

    #[test]
    fn the_pill_counts_each_state_and_skips_finished_ones() {
        use AgentStatus::{Failed, Idle, NeedsInput, Running, Unread};
        assert!(busy_parts(&[Idle, Unread]).is_empty());
        let parts = busy_parts(&[Running, Failed, NeedsInput, Idle, Running]);
        let texts: Vec<_> = parts.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["1 needs input", "1 failed", "2 working"]);
        assert_eq!(busy_parts(&[NeedsInput, NeedsInput])[0].1, "2 need input");
    }

    #[test]
    fn only_a_finished_provider_subagent_can_be_archived() {
        for (status, archives) in [("running", false), ("completed", true), ("failed", true)] {
            let (ctx, state) = test_ctx_and_state();
            let p = state.palette;
            let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
                "id": "sub-1", "parentAgentId": "parent-1", "title": "docs", "status": status,
            }))
            .unwrap();
            let mut picked = None;
            let mut frame = |events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                    events,
                    ..Default::default()
                };
                let mut right = Pos2::ZERO;
                let mut out = ctx.run_ui(raw, |ui| {
                    let top = ui.cursor().min;
                    right = Pos2::new(ui.max_rect().right() - 14.0, top.y + menu_row_height() * 0.5);
                    picked = provider_child_row(ui, &state, &p, &desc).or(picked.take());
                });
                out.textures_delta.clear();
                right
            };
            let at = frame(Vec::new());
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(at)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
            assert_eq!(matches!(picked, Some(Link::ArchiveProvider { .. })), archives, "{status}");
            assert_eq!(matches!(picked, Some(Link::OpenProvider { .. })), !archives, "{status}");
        }
    }

    #[test]
    fn provider_subagent_descriptor_maps_title_status_and_archive() {
        let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
            "id": "sub-1",
            "parentAgentId": "parent-1",
            "provider": "antigravity",
            "title": "docs-writer",
            "description": "Write README.md",
            "status": "running",
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:01Z",
            "toolCallId": "call-1",
            "archivedAt": null
        }))
        .unwrap();
        assert_eq!(desc.display_title(), "docs-writer");
        assert_eq!(desc.agent_status(), AgentStatus::Running);
        assert!(!desc.is_archived());
    }

    #[test]
    fn provider_child_row_shows_provider_badge_and_separates_from_paseo_subagents() {
        let (ctx, state) = test_ctx_and_state();
        let p = state.palette;
        let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
            "id": "sub-codex-1",
            "parentAgentId": "parent-1",
            "parentSubagentId": "sub-codex-0",
            "provider": "codex",
            "title": "Explorer",
            "status": "running",
        }))
        .unwrap();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 120.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let _ = provider_child_row(ui, &state, &p, &desc);
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Explorer"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Codex"), "texts={texts:?}");
    }

    #[test]
    fn overview_and_swarm_rows_render_swarm_title_and_worker_state() {
        let (ctx, mut state) = test_ctx_and_state();
        state.provider_subagents.insert(
            "agent-0".into(),
            vec![
                ProviderSubagentDescriptor {
                    id: "sw-1".into(),
                    parent_agent_id: "agent-0".into(),
                    provider: "antigravity".into(),
                    title: Some("parser".into()),
                    subtitle: Some("Swarm: Parser rewrite · working · Model A".into()),
                    status: "running".into(),
                    ..Default::default()
                },
                ProviderSubagentDescriptor {
                    id: "sw-2".into(),
                    parent_agent_id: "agent-0".into(),
                    parent_subagent_id: Some("sw-1".into()),
                    provider: "antigravity".into(),
                    title: Some("parser-helper".into()),
                    subtitle: Some("Swarm: Parser rewrite · waiting · Model B".into()),
                    status: "completed".into(),
                    ..Default::default()
                },
            ],
        );
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 800.0));
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(view), ..Default::default() },
            |ui| show_overview(ui, &mut state, view),
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Swarm: Parser rewrite"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "parser"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "working"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "parser-helper"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "waiting"), "texts={texts:?}");
    }

    #[test]
    fn subagent_popup_scales_with_visible_rows_and_handles_empty_pill_parts() {
        let (ctx, mut state) = test_ctx_and_state();
        let main_snap = serde_json::from_value(serde_json::json!({
            "id": "main", "title": "Main", "cwd": "/w", "status": "running",
        }))
        .unwrap();
        state.agents.insert("main".into(), AgentEntry::from_snapshot(main_snap, None));
        for i in 0..200 {
            let id = format!("sub-{i:03}");
            let snap = serde_json::from_value(serde_json::json!({
                "id": id, "title": format!("Worker {i:03}"), "cwd": "/w", "status": "running",
                "labels": {"paseo.parent-agent-id": "main"}
            }))
            .unwrap();
            state.agents.insert(id, AgentEntry::from_snapshot(snap, None));
        }
        state.rebuild_sorted_agents();
        let p = state.palette;

        // Empty parts slice must not underflow, and narrow widths must not panic.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(140.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                let _ = pill(ui, &state, &p, &[], false);
                let _ = pill(
                    ui,
                    &state,
                    &p,
                    &[(Mark::Icon(Icon::Bot), "Very long parent title that exceeds narrow column".into())],
                    false,
                );
            },
        );
        out.textures_delta.clear();

        // Open the 200-subagent popup and confirm only visible rows are painted.
        let mut pills = |ui: &mut Ui| {
            ui.add_space(600.0);
            let _ = show_agent_links(ui, &state, &p, "main");
        };
        assert!(click(&ctx, "200 subagents", &mut pills));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 800.0))),
                ..Default::default()
            },
            &mut pills,
        );
        out.textures_delta.clear();
        let worker_texts: usize = out
            .shapes
            .into_iter()
            .filter(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => text.galley.text().starts_with("Worker "),
                _ => false,
            })
            .count();
        assert!(worker_texts > 0 && worker_texts < 30, "painted {worker_texts} of 200 rows");
    }

    #[test]
    fn narrow_indented_provider_row_hides_trailing_tag_to_preserve_title() {
        let (ctx, state) = test_ctx_and_state();
        let p = state.palette;
        let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
            "id": "sub-1",
            "parentAgentId": "parent-1",
            "provider": "antigravity",
            "title": "Planner",
            "status": "running",
        }))
        .unwrap();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(150.0, 100.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            ui.set_width(140.0);
            let _ = provider_child_row_indented(ui, &state, &p, &desc, 4);
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.starts_with("Plan")), "texts={texts:?}");
        assert!(!texts.iter().any(|t| t == "Antigravity"), "tag should yield to title: {texts:?}");
    }

    #[test]
    fn narrow_child_row_hides_trailing_time_to_preserve_title() {
        let (ctx, mut state) = test_ctx_and_state();
        let snap = serde_json::from_value(serde_json::json!({
            "id": "sub-narrow",
            "title": "Builder",
            "cwd": "/w",
            "status": "idle",
            "updatedAt": "2026-12-28T00:00:00Z"
        }))
        .unwrap();
        state
            .agents
            .insert("sub-narrow".into(), AgentEntry::from_snapshot(snap, None));
        state.frame_now_secs = 1_798_416_300;
        let p = state.palette;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(110.0, 100.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_width(96.0);
                let _ = child_row(ui, &state, &p, "sub-narrow");
            },
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.starts_with("Buil")), "texts={texts:?}");
        assert!(!texts.iter().any(|t| t.ends_with('m') || t.ends_with('h')), "time should yield to title: {texts:?}");
    }
}
