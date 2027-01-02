//! The form for a question an agent asks, with its options and an answer in the user's own words.

use crate::icons::Icon;
use crate::markdown::{CachedMarkdown, InlineSpan, MdStyle, code_spans, first_text, inline_galley, line_height};
use crate::protocol::{ToolCallDetail, AgentPermissionRequest, PermissionAnswer, Question, QuestionOption};
use crate::state::tool_label;
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, TextButton, cached_no_wrap_galley, key_hints,
    paint_cached_text, paint_checkbox, paint_focus_ring, paint_hover, paint_icon, paint_meter,
    paint_radio, paint_selection, paint_truncated_text, row_galley_top, selected_fill, text_field,
    tooltip, wrapped_galley,
};
use egui::{
    Align2, Color32, CornerRadius, FontId, Id, Key, Margin, Modifiers, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use fastframe_fonts::Weight;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

/// Where the text of the question and of its options starts, past the icon, radio button or checkbox.
const TEXT_X: f32 = 24.0;
/// How far the fill of an option reaches past its content.
const OPTION_PAD: Vec2 = Vec2::new(8.0, 7.0);
/// Inner padding of preview box (e.g. permission command).
const PREVIEW_PAD: Vec2 = Vec2::new(13.0, 9.0);

/// Request questions and in-progress answers.
struct Form {
    entries: Vec<Entry>,
    active: usize,
}

struct Entry {
    question: Question,
    text: CachedMarkdown,
    /// The label and the description of each option.
    options: Vec<[Vec<InlineSpan>; 2]>,
    picked: BTreeSet<usize>,
    other: String,
}

impl Entry {
    fn new(question: Question) -> Self {
        let option = |option: &QuestionOption| {
            [&option.label, option.description.as_deref().unwrap_or_default()].map(code_spans)
        };
        Self {
            text: CachedMarkdown::from_text(question.question.clone()),
            options: question.options.iter().map(option).collect(),
            question,
            picked: BTreeSet::new(),
            other: String::new(),
        }
    }

    const fn takes_text(&self) -> bool {
        self.question.options.is_empty() || self.question.allow_other
    }

    /// Picks or unpicks an option. With a single choice it replaces a typed answer.
    fn toggle(&mut self, option: usize) {
        let was_picked = self.picked.remove(&option);
        if !self.question.multi_select {
            self.picked.clear();
            self.other.clear();
        }
        if !was_picked {
            self.picked.insert(option);
        }
    }

    /// Called after the typed answer changed. With a single choice it replaces the picked option.
    fn typed(&mut self) {
        if !self.question.multi_select && !self.other.is_empty() {
            self.picked.clear();
        }
    }

    /// True if answered (optional questions don't require input).
    fn is_filled(&self) -> bool {
        !self.picked.is_empty() || self.takes_text() && !self.other.trim().is_empty()
    }

    /// The answer, or `None` while there is none.
    fn answer(&self) -> Option<String> {
        let labels = self.picked.iter().map(|&i| self.question.options[i].label.as_str());
        let other = Some(self.other.trim()).filter(|text| self.takes_text() && !text.is_empty());
        let parts: Vec<&str> = labels.chain(other).collect();
        if parts.is_empty() {
            (self.takes_text() && self.question.allow_empty).then(String::new)
        } else {
            Some(parts.join(", "))
        }
    }
}

impl Form {
    fn new(questions: Vec<Question>) -> Self {
        Self { entries: questions.into_iter().map(Entry::new).collect(), active: 0 }
    }

    /// The answers by header and by question, as the daemon looks up either. `None` until every
    /// question has one.
    fn answers(&self) -> Option<Map<String, Value>> {
        let mut answers = Map::new();
        for entry in &self.entries {
            let answer = entry.answer()?;
            answers.insert(entry.question.header.clone(), answer.clone().into());
            answers.insert(entry.question.question.clone(), answer.into());
        }
        Some(answers)
    }

    fn submit(&self, input: Option<&Value>) -> Option<PermissionAnswer> {
        let mut input = input.cloned().unwrap_or_default();
        input["answers"] = self.answers()?.into();
        Some(PermissionAnswer::Allow { action_id: None, updated_input: Some(input) })
    }

    /// Dismissing a request that only has optional text answers it with nothing.
    fn dismiss(&self, input: Option<&Value>) -> PermissionAnswer {
        let optional = |entry: &Entry| entry.question.allow_empty && entry.question.options.is_empty();
        if self.entries.iter().all(optional)
            && let Some(answer) = self.submit(input)
        {
            return answer;
        }
        PermissionAnswer::Deny { action_id: None, message: Some("Dismissed by user".to_owned()) }
    }
}

/// What `request` asks for in a line: its first question, the start of its plan, or its title.
pub fn asked(request: &AgentPermissionRequest) -> String {
    let question = request.questions().and_then(|questions| first_text(&questions[0].question));
    let plan = || first_text(request.plan()?);
    question.or_else(plan).unwrap_or_else(|| title(request))
}

/// `request` title (defaults to its tool-call name).
pub fn title(request: &AgentPermissionRequest) -> String {
    let own = request.title.clone().filter(|title| !title.is_empty() && *title != request.name);
    let network = || Some(format!("Network access to {}", host(request)?));
    own.or_else(network).unwrap_or_else(|| tool_label(&request.name, request.detail.as_ref()))
}

/// The host that a command in the sandbox of Claude Code wants to reach.
fn host(request: &AgentPermissionRequest) -> Option<&str> {
    request.input.as_ref().filter(|_| request.name == "SandboxNetworkAccess")?.get("host")?.as_str()
}

/// The title of `request` without the command or path at its end, which the card shows below it.
pub fn short_title(request: &AgentPermissionRequest) -> String {
    let title = title(request);
    let below = request.detail.as_ref().and_then(ToolCallDetail::primary_summary);
    let short = below.and_then(|below| title.strip_suffix(below)?.strip_suffix(": "));
    short.unwrap_or(&title).to_owned()
}

/// The command, file or address that a request is about.
pub fn subject(request: &AgentPermissionRequest) -> Option<&str> {
    let detail = request.detail.as_ref().and_then(ToolCallDetail::primary_summary);
    let input = || request.input.as_ref()?.get("command")?.as_str();
    detail.or_else(input).or_else(|| host(request)).map(str::trim).filter(|subject| !subject.is_empty())
}

fn card_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    }
}

fn control_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(6)
    }
}

fn cap_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(3)
    } else {
        CornerRadius::same(4)
    }
}

/// Shows the form when `request` holds questions this version can read. The outer `None` means it
/// does not; the inner one that there is no answer yet.
pub fn show_question(
    ui: &mut Ui,
    p: &Palette,
    request: &AgentPermissionRequest,
    style: MdStyle,
) -> Option<Option<PermissionAnswer>> {
    let id = Id::unique(("question_form", &request.id));
    let kept = ui.data(|data| data.get_temp::<Arc<Mutex<Form>>>(id));
    let form = match kept {
        Some(form) => form,
        None => {
            let form = Arc::new(Mutex::new(Form::new(request.questions()?)));
            ui.data_mut(|data| data.insert_temp(id, form.clone()));
            form
        }
    };
    let mut form = form.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border_accent))
        .corner_radius(card_radius(p))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.push_id(id, |ui| show_form(ui, p, &mut form, request.input.as_ref(), style)).inner
        })
        .inner;
    // Keep the form in temp data until the request is confirmed resolved so
    // failed or disconnected permission submissions restore typed answers intact.
    Some(answer)
}

const DIGIT_KEYS: [Key; 9] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

/// Returns the 0-based option index if a plain number key `1..=9` was pressed while no text field
/// holds keyboard focus.
fn take_digit_shortcut(ui: &Ui, option_count: usize) -> Option<usize> {
    if option_count == 0 || ui.ctx().egui_wants_keyboard_input() {
        return None;
    }
    let limit = option_count.min(DIGIT_KEYS.len());
    ui.input_mut(|i| {
        for (idx, &key) in DIGIT_KEYS[..limit].iter().enumerate() {
            if i.consume_key(Modifiers::NONE, key) {
                return Some(idx);
            }
        }
        None
    })
}

fn show_form(
    ui: &mut Ui,
    p: &Palette,
    form: &mut Form,
    input: Option<&Value>,
    style: MdStyle,
) -> Option<PermissionAnswer> {
    let count = form.entries.len();
    if count > 1 {
        if !ui.ctx().egui_wants_keyboard_input() {
            ui.input_mut(|i| {
                if form.active + 1 < count && i.consume_key(Modifiers::ALT, Key::ArrowRight) {
                    form.active += 1;
                } else if form.active > 0 && i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
                    form.active -= 1;
                }
            });
        }
        let answered = form.entries.iter().filter(|e| e.is_filled()).count();
        let max_tab_w = ui.available_width().max(ui_row(60.0));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(4.0);
            for (i, entry) in form.entries.iter().enumerate() {
                let header = Some(entry.question.header.as_str()).filter(|text| !text.is_empty());
                let number = format!("Question {}", i + 1);
                let label = header.unwrap_or(&number);
                if show_tab(ui, p, label, entry.is_filled(), i == form.active, max_tab_w).clicked() {
                    form.active = i;
                }
            }
        });
        ui.add_space(6.0);
        let (bar_row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(14.0)), Sense::hover());
        let label = format!("{answered}/{count} answered");
        let label_w = cached_no_wrap_galley(
            ui.painter(),
            &label,
            ui_font(Weight::Regular, 11.0),
            p.foreground_muted,
        )
        .size()
        .x;
        let bar_w = bar_row.width() - label_w - 10.0;
        if bar_w >= 16.0 {
            let bar_rect = Rect::from_min_size(
                Pos2::new(bar_row.left(), bar_row.center().y - 2.0),
                Vec2::new(bar_w, 4.0),
            );
            let share = answered as f32 / count as f32;
            let fill = if answered == count { p.status_success } else { p.accent_bright };
            paint_meter(ui, p, bar_rect, share, fill);
        }
        if bar_row.width() >= label_w {
            paint_cached_text(
                ui.painter(),
                Pos2::new(bar_row.right(), bar_row.center().y),
                Align2::RIGHT_CENTER,
                &label,
                ui_font(Weight::Regular, 11.0),
                p.foreground_muted,
            );
        } else {
            paint_truncated_text(
                ui.painter(),
                bar_row.left(),
                bar_row.center().y,
                bar_row.width(),
                &label,
                ui_font(Weight::Regular, 11.0),
                p.foreground_muted,
            );
        }
        ui.add_space(8.0);
    }

    let active = form.active;
    let entry = &mut form.entries[active];
    let option_count = entry.question.options.len();
    if let Some(digit_idx) = take_digit_shortcut(ui, option_count) {
        entry.toggle(digit_idx);
    }
    let row = ui.available_rect_before_wrap();
    let icon_at = row.min + Vec2::new(8.0, line_height(style.font_size, 1.4) * 0.5);
    paint_icon(
        ui,
        Icon::MessageCircleQuestionMark,
        icon_at,
        16.0,
        p.status_text(p.status_warning, p.surface1),
    );
    let text_min_x = (row.left() + TEXT_X).min((row.right() - 1.0).max(row.left()));
    let text = UiBuilder::new().max_rect(row.with_min_x(text_min_x));
    ui.scope_builder(text, |ui| {
        entry.text.render(ui, &p.on_card(), style, None);
        if entry.question.multi_select && option_count > 0 {
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new("Select all that apply")
                    .font(ui_font(Weight::Regular, 11.5))
                    .color(p.foreground_muted),
            );
        }
    });
    ui.add_space(8.0);
    for i in 0..option_count {
        if show_option(ui, p, entry, i, style) {
            entry.toggle(i);
        }
        ui.add_space(2.0);
    }
    let mut entered = false;
    let mut field_has_focus = false;
    if entry.takes_text() {
        ui.add_space(4.0);
        let hint = entry
            .question
            .placeholder
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if entry.question.options.is_empty() {
                if entry.question.allow_empty {
                    "Type your answer (optional)…"
                } else {
                    "Type your answer…"
                }
            } else {
                "Other…"
            });
        let width = ui.available_width();
        let salt = ("answer", active);
        let field = text_field(ui, p, salt, &mut entry.other, hint, width, FieldStyle::default());
        if field.changed() {
            entry.typed();
        }
        field_has_focus = field.has_focus();
        entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    }

    ui.add_space(12.0);
    let last = active + 1 == count;
    let ready = if last { form.answers().is_some() } else { form.entries[active].answer().is_some() };
    let allow_quick_submit = field_has_focus || !ui.ctx().egui_wants_keyboard_input();
    let quick_submit = ready
        && allow_quick_submit
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let first_unanswered = if last && !ready && count > 1 {
        form.entries.iter().position(|e| e.answer().is_none())
    } else {
        None
    };
    let unanswered_count = if first_unanswered.is_some() {
        form.entries.iter().filter(|e| e.answer().is_none()).count()
    } else {
        0
    };
    let mut answer = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        if count > 1 && active > 0 {
            if TextButton::new(ButtonKind::Ghost, "Back")
                .icon(Icon::ChevronLeft)
                .show(ui, p)
                .clicked()
            {
                form.active -= 1;
            }
        }
        let label = if last { "Submit" } else { "Next" };
        let next = TextButton::new(ButtonKind::Primary, label)
            .enabled(ready)
            .show(ui, p);
        if ready && (next.clicked() || entered || quick_submit) {
            if last {
                answer = form.submit(input);
            } else {
                form.active += 1;
            }
        }
        if let Some(unanswered_idx) = first_unanswered {
            let note = if unanswered_count == 1 {
                "1 unanswered".to_owned()
            } else {
                format!("{unanswered_count} unanswered")
            };
            let jump = tooltip(
                TextButton::new(ButtonKind::Ghost, &note)
                    .icon(Icon::ArrowRight)
                    .show(ui, p),
                p,
                "Jump to first unanswered question",
                None,
            );
            if jump.clicked() {
                form.active = unanswered_idx;
            }
        }
        let dismiss = form
            .entries
            .iter()
            .find_map(|entry| entry.question.dismiss_label.as_deref())
            .filter(|s| !s.trim().is_empty());
        let dismiss = TextButton::new(ButtonKind::Secondary, dismiss.unwrap_or("Dismiss"));
        if dismiss.show(ui, p).clicked() {
            answer = Some(form.dismiss(input));
        }
        ui.add_space(4.0);
        let digits = match option_count.min(9) {
            0 => None,
            1 => Some("1".to_owned()),
            max => Some(format!("1–{max}")),
        };
        let mut hints: Vec<(&str, &str)> = Vec::new();
        if let Some(d) = digits.as_deref() {
            hints.push((d, "pick"));
        }
        if count > 1 {
            hints.push(("Alt+←/→", "switch"));
        }
        let submit_key = if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" };
        hints.push((submit_key, if last { "submit" } else { "next" }));
        key_hints(ui, p, &hints);
    });
    answer
}

/// Question tab (fixed width regardless of answered/active state, capped to `max_tab_w`).
fn show_tab(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    filled: bool,
    active: bool,
    max_tab_w: f32,
) -> Response {
    let font = ui_font(Weight::Medium, 13.0);
    let full = cached_no_wrap_galley(ui.painter(), label, font.clone(), Color32::PLACEHOLDER);
    let full_w = (full.size().x + 38.0).ceil();
    let truncated = full_w > max_tab_w;
    let tab_w = full_w.min(max_tab_w);
    let galley = if truncated {
        crate::ui::widgets::truncated_galley(
            ui.painter(),
            label,
            font,
            Color32::PLACEHOLDER,
            (tab_w - 38.0).max(16.0),
        )
    } else {
        full
    };
    let size = Vec2::new(tab_w, ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let radius = control_radius(p);
    if active {
        paint_selection(ui.painter(), p, rect, radius.nw, selected_fill(p));
    }
    paint_hover(ui, p, resp.id, rect, radius, hot && !active);
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, p.accent_bright.gamma_multiply(0.6)),
            StrokeKind::Inside,
        );
    }
    paint_focus_ring(ui, p, rect, &resp);
    let p_sel = &p.when_selected(active);
    let cy = rect.center().y;
    let (icon, tint) = if filled {
        (Icon::CircleCheck, p_sel.accent_bright)
    } else {
        (Icon::Circle, p_sel.foreground_extra_muted)
    };
    paint_icon(ui, icon, Pos2::new(rect.left() + 15.0, cy), 14.0, tint);
    let at = Pos2::new(rect.left() + 28.0, row_galley_top(ui.painter(), cy, &galley));
    let color = if active || hot { p_sel.foreground } else { p_sel.foreground_muted };
    ui.painter().galley_with_override_text_color(at, galley, color);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, active, label));
    if truncated {
        tooltip(resp, p, label, None)
    } else {
        resp
    }
}

/// One option with its description and preview. Returns whether it was clicked.
fn show_option(ui: &mut Ui, base_p: &Palette, entry: &Entry, index: usize, style: MdStyle) -> bool {
    let option = &entry.question.options[index];
    let picked = entry.picked.contains(&index);
    let multi = entry.question.multi_select;
    let width = ui.available_width();
    let cap_size = ui_row(18.0);
    let show_cap = index < DIGIT_KEYS.len() && width >= ui_row(160.0);
    let badge_w = if show_cap { cap_size + 8.0 } else { 0.0 };
    let text_w = (width - TEXT_X - badge_w).max(16.0);
    let p = &base_p.when_selected(picked);
    let on_row = if picked && p.win2k { Palette { surface2: p.surface1, ..*p } } else { p.on_card() };
    let galley = |spans: &[InlineSpan], weight, color| {
        inline_galley(ui, spans, &on_row, (weight, ui_px(13.0)), color, text_w)
    };
    let [name, about] = &entry.options[index];
    let label = galley(name, Weight::Medium, p.foreground);
    let has_text = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
    let description = has_text(&option.description).then(|| galley(about, Weight::Regular, p.foreground_muted));
    let mono = FontId::monospace(style.code_font_size);
    let preview = option.preview.as_ref().filter(|text| !text.is_empty());
    // Preview sits on its own `surface0` box, so its ink uses `base_p` rather than selection ink.
    let preview = preview.map(|text| {
        wrapped_galley(ui, text, mono, base_p.foreground, (text_w - 2.0 * PREVIEW_PAD.x).max(16.0))
    });

    let mut height = 2.0 * OPTION_PAD.y + label.size().y;
    if let Some(text) = &description {
        height += 2.0 + text.size().y;
    }
    if let Some(text) = &preview {
        height += 6.0 + text.size().y + 2.0 * PREVIEW_PAD.y;
    }
    let (row, _) = ui.allocate_exact_size(Vec2::new(width, height.ceil()), Sense::hover());
    let rect = row.expand2(Vec2::new(OPTION_PAD.x, 0.0));
    let id = ui.scope_id().with((&entry.question.question, index));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let role = if multi { egui::Role::CheckBox } else { egui::Role::RadioButton };
    let name = || name.iter().map(InlineSpan::text).collect::<String>();
    resp.widget_info(|| egui::WidgetInfo::selected(role, true, picked, name()));
    if !ui.is_rect_visible(rect) {
        return resp.clicked();
    }

    let radius = control_radius(base_p);
    let hot = resp.hovered() || resp.has_focus();
    let classic = base_p.win2k || base_p.winxp || base_p.macos9 || base_p.nextstep;
    if picked {
        paint_selection(ui.painter(), base_p, rect, radius.nw, selected_fill(base_p));
        if !classic {
            let bar = Rect::from_min_max(
                Pos2::new(rect.left() + 1.0, rect.top() + 5.0),
                Pos2::new(rect.left() + 3.5, rect.bottom() - 5.0),
            );
            ui.painter().rect_filled(bar, CornerRadius::same(2), base_p.accent_bright);
        }
    }
    paint_hover(ui, base_p, resp.id, rect, radius, !picked && hot);
    if resp.is_pointer_button_down_on() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, base_p.accent_bright.gamma_multiply(0.6)),
            StrokeKind::Inside,
        );
    }
    paint_focus_ring(ui, base_p, rect, &resp);
    let row_h = label.rows.first().map_or(18.0, |row| row.size.y);
    let mark_y = rect.top() + OPTION_PAD.y + row_h * 0.5;
    let mark = Pos2::new(row.left() + 8.0, mark_y);
    paint_mark(ui, p, mark, picked, multi);
    if show_cap {
        let cap_rect = Rect::from_center_size(
            Pos2::new(row.right() - cap_size * 0.5, mark_y),
            Vec2::splat(cap_size),
        );
        let cap_fill = if picked {
            p.accent_bright.gamma_multiply(0.18)
        } else {
            p.surface2
        };
        let cap_stroke = Stroke::new(
            1.0,
            if picked || hot {
                p.accent_bright.gamma_multiply(0.55)
            } else {
                p.border
            },
        );
        ui.painter()
            .rect(cap_rect, cap_radius(base_p), cap_fill, cap_stroke, StrokeKind::Inside);
        let digit = (b'1' + index as u8) as char;
        let mut buf = [0u8; 4];
        let cap_color = if picked {
            if classic { p.foreground } else { p.accent_text() }
        } else if hot {
            p.foreground
        } else {
            p.foreground_extra_muted
        };
        paint_cached_text(
            ui.painter(),
            cap_rect.center(),
            Align2::CENTER_CENTER,
            digit.encode_utf8(&mut buf),
            ui_font(Weight::Medium, 11.0),
            cap_color,
        );
    }

    let mut at = rect.min + OPTION_PAD + Vec2::new(TEXT_X, 0.0);
    let label_h = label.size().y;
    ui.painter().galley(at, label, p.foreground);
    at.y += label_h;
    if let Some(text) = description {
        at.y += 2.0;
        let text_h = text.size().y;
        ui.painter().galley(at, text, p.foreground_muted);
        at.y += text_h;
    }
    if let Some(text) = preview {
        at.y += 6.0;
        let size = Vec2::new(text_w, text.size().y + 2.0 * PREVIEW_PAD.y);
        let area = Rect::from_min_size(at, size);
        let stroke = Stroke::new(1.0, base_p.border);
        ui.painter().rect(area, radius, base_p.surface0, stroke, StrokeKind::Inside);
        ui.painter().galley(at + PREVIEW_PAD, text, base_p.foreground);
    }
    resp.clicked()
}

/// Radio button (single-select) or checkbox (multi-select).
fn paint_mark(ui: &Ui, p: &Palette, center: Pos2, picked: bool, multi: bool) {
    if multi {
        paint_checkbox(ui, p, center, picked);
        return;
    }
    paint_radio(ui, p, center, picked);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(questions: Value) -> AgentPermissionRequest {
        let input = json!({ "questions": questions, "source": "kept" });
        serde_json::from_value(json!({ "id": "q", "kind": "question", "input": input })).unwrap()
    }

    fn form(request: &AgentPermissionRequest) -> Form {
        Form::new(request.questions().unwrap())
    }

    fn sent(answer: PermissionAnswer) -> Value {
        answer.to_json()
    }

    #[test]
    fn a_command_that_wants_to_leave_the_sandbox_names_the_host() {
        let request = |name: &str, title: Option<&str>| -> AgentPermissionRequest {
            let input = json!({ "host": "example.com" });
            let detail = json!({ "type": "unknown", "input": input, "output": null });
            serde_json::from_value(json!({ "id": "n", "kind": "tool", "name": name, "title": title, "input": input, "detail": detail })).unwrap()
        };
        let asked_for = request("SandboxNetworkAccess", None);
        assert_eq!(title(&asked_for), "Network access to example.com");
        assert_eq!((short_title(&asked_for), subject(&asked_for)), (title(&asked_for), Some("example.com")));
        assert_eq!(title(&request("SandboxNetworkAccess", Some("From the daemon"))), "From the daemon");
        assert!(!title(&request("Other", None)).contains("Network access"));
    }

    #[test]
    fn submits_answers_by_header_and_question() {
        let request = request(json!([
            { "question": "Which one?", "header": "Pick", "options": [{ "label": "A" }, { "label": "B" }], "allowOther": true },
            { "question": "Which ones?", "header": "Many", "multiSelect": true, "allowOther": true,
              "options": [{ "label": "X" }, { "label": "Y" }, { "label": "Z" }] },
        ]));
        let mut form = form(&request);
        form.entries[0].toggle(0);
        form.entries[0].toggle(1);
        assert!(form.submit(request.input.as_ref()).is_none(), "the second question is open");
        form.entries[1].toggle(2);
        form.entries[1].toggle(0);
        form.entries[1].other = " mine ".to_owned();
        form.entries[1].typed();
        let response = sent(form.submit(request.input.as_ref()).unwrap());
        assert_eq!(response["behavior"], "allow");
        assert_eq!(response["updatedInput"]["source"], "kept");
        assert_eq!(
            response["updatedInput"]["answers"],
            json!({ "Pick": "B", "Which one?": "B", "Many": "X, Z, mine", "Which ones?": "X, Z, mine" })
        );
    }

    #[test]
    fn a_single_choice_and_a_typed_answer_replace_each_other() {
        let request = request(json!([
            { "question": "Q", "header": "H", "options": [{ "label": "A" }], "allowOther": true },
        ]));
        let mut form = form(&request);
        let entry = &mut form.entries[0];
        entry.toggle(0);
        entry.other = "mine".to_owned();
        entry.typed();
        assert_eq!(entry.answer().as_deref(), Some("mine"));
        entry.toggle(0);
        assert_eq!(entry.answer().as_deref(), Some("A"));
        entry.toggle(0);
        assert_eq!(entry.answer(), None);
    }

    #[test]
    fn dismissing_denies_unless_the_answer_is_optional() {
        let open = request(json!([{ "question": "Q", "header": "H", "options": [{ "label": "A" }] }]));
        assert_eq!(
            sent(form(&open).dismiss(open.input.as_ref())),
            json!({ "behavior": "deny", "message": "Dismissed by user" })
        );
        let optional = request(json!([{ "question": "Q", "header": "H", "options": [], "allowEmpty": true }]));
        let response = sent(form(&optional).dismiss(optional.input.as_ref()));
        assert_eq!(response["behavior"], "allow");
        assert_eq!(response["updatedInput"]["answers"], json!({ "H": "", "Q": "" }));
    }

    /// The left edges of the texts of `form`, by text. Icons have no image here and are left out.
    fn lefts(form: &mut Form) -> Vec<(String, f32)> {
        let mut texts = Vec::new();
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = MdStyle { font_size: 15.0, code_font_size: 12.0, muted: false };
        let output = ctx.run_ui(Default::default(), |ui| {
            show_form(ui, &p, form, None, style);
        });
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape
                && !text.galley.text().starts_with('⚠')
            {
                texts.push((text.galley.text().to_owned(), text.pos.x));
            }
        }
        output.drop_without_applying_deltas();
        texts
    }

    #[test]
    fn tabs_stay_in_place_when_answered_and_left() {
        let request = request(json!([
            { "question": "One?", "header": "First", "options": [{ "label": "A", "preview": "a" }] },
            { "question": "Two?", "header": "Second", "options": [], "allowEmpty": true },
            { "question": "Three?", "header": "Third", "options": [{ "label": "B" }] },
        ]));
        let mut form = form(&request);
        let tabs = |form: &mut Form| lefts(form)[..3].to_vec();
        let before = tabs(&mut form);
        assert_eq!(before[2].0, "Third");
        form.entries[0].toggle(0);
        form.active = 1;
        assert_eq!(tabs(&mut form), before);
        assert!(form.entries[0].is_filled());
        assert!(!form.entries[1].is_filled(), "an optional question nobody answered has no check");
    }

    #[test]
    fn the_question_and_its_options_start_at_the_same_place() {
        let request = request(json!([
            { "question": "Which one?", "header": "H", "options": [{ "label": "A", "description": "About A" }] },
        ]));
        let texts = lefts(&mut form(&request));
        let left = |wanted: &str| texts.iter().find(|(text, _)| text == wanted).unwrap().1;
        assert_eq!(left("Which one?"), left("A"));
        assert_eq!(left("Which one?"), left("About A"));
    }

    #[test]
    fn the_code_of_an_option_shows_no_backticks() {
        let request = request(json!([{ "question": "Which one?", "header": "H", "options": [
            { "label": "Run `make test`", "description": "`CI` runs it" },
            { "label": "Odd ` mark", "description": "Empty `` marks" },
        ] }]));
        let mut form = form(&request);
        let texts = lefts(&mut form);
        for wanted in ["Run make test", "CI runs it", "Odd ` mark", "Empty `` marks"] {
            assert!(texts.iter().any(|(text, _)| text == wanted), "{wanted}");
        }
        form.entries[0].toggle(0);
        assert_eq!(form.entries[0].answer().as_deref(), Some("Run `make test`"), "the agent gets its own words");
    }

    #[test]
    fn the_code_of_a_chosen_option_is_readable_in_every_theme() {
        let request = request(json!([{ "question": "Which one?", "header": "H", "options": [
            { "label": "Run `make test`", "description": "`CI` runs it" },
        ] }]));
        let mut form = form(&request);
        form.entries[0].toggle(0);
        let style = MdStyle { font_size: 15.0, code_font_size: 12.0, muted: false };
        for kind in crate::theme::ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            if p.glass.is_some() {
                continue;
            }
            let row = p.surface1.blend(selected_fill(&p));
            let output = egui::Context::default().run_ui(Default::default(), |ui| {
                show_form(ui, &p, &mut form, None, style);
            });
            let mut chips = 0;
            for clipped in &output.shapes {
                let egui::Shape::Text(text) = &clipped.shape else { continue };
                for format in text.galley.job.sections.iter().map(|section| &section.format) {
                    if format.font_id.family != egui::FontFamily::Monospace {
                        continue;
                    }
                    chips += 1;
                    let ratio = crate::theme::contrast(format.color, row.blend(format.background));
                    assert!(ratio >= 4.5, "{kind:?}: {ratio:.1}");
                }
            }
            output.drop_without_applying_deltas();
            assert_eq!(chips, 2, "{kind:?}");
        }
    }

    #[test]
    fn a_request_is_named_after_its_question_or_plan() {
        let mut request = request(json!([
            { "question": "Run on **staging** or `prod`?\n\nMore about it.", "header": "H", "options": [] },
        ]));
        request.name = "AskUserQuestion".to_owned();
        assert_eq!(asked(&request), "Run on staging or prod?");
        request.kind = "plan".to_owned();
        request.input = Some(json!({ "plan": "## Move the `orders`\n\nIn batches." }));
        assert_eq!(asked(&request), "Move the orders");
        request.kind = "tool".to_owned();
        request.name = "mcp__docs__find_page".to_owned();
        assert_eq!(asked(&request), "docs.find_page");
        request.title = Some(request.name.clone());
        assert_eq!(asked(&request), "docs.find_page");
        request.title = Some("Run a command".to_owned());
        assert_eq!(asked(&request), "Run a command");
    }

    #[test]
    fn requests_without_readable_questions_have_no_form() {
        assert!(request(json!([])).questions().is_none());
        assert!(request(json!([{ "header": "H", "options": [] }])).questions().is_none());
        let mut tool = request(json!([{ "question": "Q", "header": "H", "options": [] }]));
        assert!(tool.questions().is_some());
        tool.kind = "tool".to_owned();
        assert!(tool.questions().is_none());
    }

    #[test]
    fn digit_keys_pick_options_and_ctrl_enter_submits() {
        let req = request(json!([
            {
                "question": "Pick one",
                "header": "Choice",
                "options": [
                    { "label": "Alpha" },
                    { "label": "Beta" },
                ],
                "allowOther": false,
            },
        ]));
        let mut f = form(&req);
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let style = MdStyle { font_size: 14.0, code_font_size: 13.0, muted: false };

        let press = |key: Key, modifiers: Modifiers| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };

        let mut ans = None;
        let mut out = ctx.run_ui(press(Key::Num2, Modifiers::NONE), |ui| {
            ans = show_form(ui, &p, &mut f, req.input.as_ref(), style);
        });
        out.textures_delta.clear();
        assert!(ans.is_none());
        assert_eq!(f.entries[0].answer().as_deref(), Some("Beta"));

        let mut out = ctx.run_ui(press(Key::Enter, Modifiers::COMMAND), |ui| {
            ans = show_form(ui, &p, &mut f, req.input.as_ref(), style);
        });
        out.textures_delta.clear();
        let submitted = ans.expect("Ctrl+Enter should submit ready form");
        assert_eq!(sent(submitted)["updatedInput"]["answers"]["Choice"], "Beta");
    }

    #[test]
    fn ctrl_enter_is_not_consumed_when_unready_or_external_field_is_focused() {
        let req = request(json!([
            {
                "question": "Pick one",
                "header": "Choice",
                "options": [
                    { "label": "Alpha" },
                    { "label": "Beta" },
                ],
                "allowOther": false,
            },
        ]));
        let mut f = form(&req);
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let style = MdStyle { font_size: 14.0, code_font_size: 13.0, muted: false };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        let cmd_enter = || egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
            ..Default::default()
        };

        // Unanswered form must not consume Cmd+Enter.
        let mut still_present = false;
        let mut out = ctx.run_ui(cmd_enter(), |ui| {
            let ans = show_form(ui, &p, &mut f, req.input.as_ref(), style);
            assert!(ans.is_none());
            still_present = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        });
        out.textures_delta.clear();
        assert!(still_present, "unready question must not swallow Cmd+Enter");

        // Answered form must not steal Cmd+Enter while an external text field holds focus.
        f.entries[0].toggle(0);
        let mut other_text = String::new();
        let other_id = Id::new("external_composer");
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut other_text).id(other_id));
                r.request_focus();
            },
        );
        out.textures_delta.clear();

        let mut ans = None;
        let mut out = ctx.run_ui(cmd_enter(), |ui| {
            let _ = ui.add(egui::TextEdit::singleline(&mut other_text).id(other_id));
            ans = show_form(ui, &p, &mut f, req.input.as_ref(), style);
        });
        out.textures_delta.clear();
        assert!(ans.is_none(), "external text focus must block question quick-submit");
    }

    #[test]
    fn chosen_option_preview_is_readable_in_every_theme() {
        let req = request(json!([{
            "question": "Pick a plan",
            "header": "Plan",
            "options": [{ "label": "Fast", "preview": "cargo test --locked" }],
        }]));
        let mut f = form(&req);
        f.entries[0].toggle(0);
        let style = MdStyle { font_size: 14.0, code_font_size: 12.0, muted: false };
        for kind in crate::theme::ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            if p.glass.is_some() {
                continue;
            }
            let output = egui::Context::default().run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 320.0))),
                    ..Default::default()
                },
                |ui| {
                    show_form(ui, &p, &mut f, None, style);
                },
            );
            let color = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "cargo test --locked" => {
                        t.galley.job.sections.first().map(|sec| sec.format.color)
                    }
                    _ => None,
                })
                .expect("preview text should render");
            let ratio = crate::theme::contrast(color, p.surface0);
            output.drop_without_applying_deltas();
            assert!(ratio >= 4.5, "{kind:?}: preview contrast {ratio:.1} too low");
        }
    }

    #[test]
    fn tabs_wrap_cleanly_instead_of_truncating_on_narrow_cards() {
        let req = request(json!([
            { "question": "Q1?", "header": "Environment", "options": [{ "label": "A" }] },
            { "question": "Q2?", "header": "Authentication", "options": [{ "label": "B" }] },
            { "question": "Q3?", "header": "Deployment", "options": [{ "label": "C" }] },
        ]));
        let mut f = form(&req);
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = MdStyle { font_size: 14.0, code_font_size: 12.0, muted: false };
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(260.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_width(240.0);
                show_form(ui, &p, &mut f, None, style);
            },
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        for header in ["Environment", "Authentication", "Deployment"] {
            assert!(
                texts.iter().any(|t| t == header),
                "tab {header:?} should wrap at full text instead of truncating: {texts:?}"
            );
        }
    }
}
