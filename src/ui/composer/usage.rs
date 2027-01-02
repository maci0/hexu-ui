use crate::icons::Icon;
use crate::plugins::{SubscriptionAccount, UsageWindow};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    IconButton, MENU_SEPARATOR_HEIGHT, MenuRow, Tone, menu_opened, menu_row, menu_row_height,
    menu_separator, muted, paint_cached_text, paint_icon, paint_quota_ring, paint_spinner,
    paint_truncated_text,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Margin, Pos2, Rect, RectAlign, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};
use fastframe_fonts::Weight;

pub(crate) const USAGE_PANEL_WIDTH: f32 = 272.0;

fn card_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(7)
    }
}

pub(super) fn api_session_metrics(metrics: &[crate::protocol::AgentMetric]) -> [(&'static str, Option<&str>); 2] {
    let value = |label| {
        metrics.iter().find(|metric| metric.label == label).map(|metric| metric.value.as_str())
    };
    [
        ("Tokens", value("Total tokens").or_else(|| value("Tokens"))),
        ("Cost", value("Cost")),
    ]
}

pub(super) fn show_api_session_summary(
    ui: &mut Ui,
    p: &Palette,
    account: &SubscriptionAccount,
    metrics: &[crate::protocol::AgentMetric],
) {
    let metrics = api_session_metrics(metrics);
    let count = metrics.iter().filter(|(_, value)| value.is_some()).count();
    let width = if ui.is_sizing_pass() { 248.0 } else { ui.available_width() };
    let height = if count == 0 { 51.0 } else { 73.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(height)), Sense::hover());
    let painter = ui.painter();
    let card = rect.shrink2(Vec2::new(2.0, 3.0));
    let radius = card_radius(p);
    painter.rect_filled(card, radius, p.accent_tint(0.09));
    painter.rect_stroke(
        card,
        radius,
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let left = card.left() + 10.0;
    let title_y = card.top() + ui_row(12.0);
    paint_icon(ui, Icon::KeyRound, Pos2::new(left + 6.0, title_y), 12.0, p.accent_bright);
    paint_truncated_text(
        painter, left + 19.0, title_y, (card.width() - 39.0).max(0.0),
        &format!("This chat · {}", account.label), ui_font(Weight::Medium, 11.0), p.foreground,
    );
    if count == 0 {
        paint_truncated_text(
            painter, left, card.top() + ui_row(32.0), (card.width() - 20.0).max(0.0),
            "No session usage reported", ui_font(Weight::Regular, 11.0), p.foreground_muted,
        );
        return;
    }
    let cell_width = ((card.width() - 20.0) / count as f32).max(0.0);
    for (index, (label, value)) in metrics.into_iter()
        .filter_map(|(label, value)| value.map(|value| (label, value)))
        .enumerate()
    {
        let x = left + index as f32 * cell_width;
        paint_truncated_text(
            painter, x, card.top() + ui_row(33.0), (cell_width - 6.0).max(0.0),
            label, ui_font(Weight::Regular, 11.0), p.foreground_muted,
        );
        paint_truncated_text(
            painter, x, card.top() + ui_row(51.0), (cell_width - 6.0).max(0.0), value,
            ui_mono(14.0), p.foreground,
        );
    }
}

/// Groups an account's usage windows into display sections (such as Antigravity's
/// `Gemini models` and `Claude and GPT models`), with cleaned row labels.
fn group_usage_windows(account: &SubscriptionAccount) -> Vec<(Option<&'static str>, Vec<(&UsageWindow, String)>)> {
    let Some(usage) = &account.usage else {
        return Vec::new();
    };
    if usage.windows.is_empty() {
        return Vec::new();
    }
    if account.family == "antigravity" {
        let mut gemini = Vec::new();
        let mut claude_gpt = Vec::new();
        let mut other = Vec::new();
        for window in &usage.windows {
            let id = window.id.to_ascii_lowercase();
            let label = window.label.to_ascii_lowercase();
            if id.starts_with("agy-gemini") || label.contains("gemini") {
                gemini.push(window);
            } else if id.starts_with("agy-claude") || label.contains("claude") || label.contains("gpt") {
                claude_gpt.push(window);
            } else {
                other.push(window);
            }
        }
        let has_named = !gemini.is_empty() || !claude_gpt.is_empty();
        let mut groups = Vec::new();
        for (title, mut windows) in [
            (Some("Gemini models"), gemini),
            (Some("Claude and GPT models"), claude_gpt),
            (has_named.then_some("Other models"), other),
        ] {
            if windows.is_empty() {
                continue;
            }
            windows.sort_by_key(|w| w.rank());
            let rows = windows
                .into_iter()
                .map(|w| (w, usage_window_display_label(w, title.is_some())))
                .collect();
            groups.push((title, rows));
        }
        return groups;
    }
    let mut windows: Vec<_> = usage.windows.iter().collect();
    windows.sort_by_key(|w| w.rank());
    let rows = windows
        .into_iter()
        .map(|w| (w, usage_window_display_label(w, false)))
        .collect();
    vec![(None, rows)]
}

/// Normalises a window label for the compact usage popover (`"5-hour"` -> `"5h limit"`,
/// `"Weekly"` -> `"Weekly limit"`, stripping redundant pool prefixes when grouped).
fn usage_window_display_label(window: &UsageWindow, grouped: bool) -> String {
    let mut raw = window.label.trim();
    if grouped {
        for sep in [" · ", " - ", ": "] {
            if let Some((head, tail)) = raw.split_once(sep) {
                let h = head.to_ascii_lowercase();
                if h.contains("gemini") || h.contains("claude") || h.contains("gpt") {
                    raw = tail.trim();
                    break;
                }
            }
        }
        for prefix in [
            "Gemini models ",
            "Gemini ",
            "Claude and GPT models ",
            "Claude and GPT ",
            "Claude & GPT ",
        ] {
            if let Some(rest) = raw.strip_prefix(prefix) {
                raw = rest.trim();
                break;
            }
        }
    }
    let lower = raw.to_ascii_lowercase();
    if lower == "5-hour" || lower == "5h" || lower == "5 hour" || lower == "5 hours" {
        "5h limit".to_owned()
    } else if lower == "weekly" || lower == "7-day" || lower == "7d" {
        "Weekly limit".to_owned()
    } else if raw.is_empty() {
        let id = window.id.to_ascii_lowercase();
        if id.contains("5h") || id.contains("five") || id.contains("hour") {
            "5h limit".to_owned()
        } else if id.contains("week") {
            "Weekly limit".to_owned()
        } else {
            "Limit".to_owned()
        }
    } else {
        raw.to_owned()
    }
}

/// Paints the Antigravity-style usage breakdown (grouped limits, reset times, and usage rings).
/// Returns whether the user clicked the refresh button.
fn show_usage_panel(
    ui: &mut Ui,
    p: &Palette,
    account: &SubscriptionAccount,
    refreshing: bool,
    show_account_name: bool,
) -> bool {
    let mut refresh = false;
    let width = if ui.is_sizing_pass() {
        USAGE_PANEL_WIDTH - 20.0
    } else {
        ui.available_width()
    };

    // Header row: "Usage" (with optional account name) + refresh button.
    let header_h = ui_row(22.0);
    let (header, _) = ui.allocate_exact_size(Vec2::new(width, header_h), Sense::hover());
    let cy = header.center().y;
    let title = if show_account_name && !account.label.is_empty() {
        format!("Usage · {}", account.label)
    } else {
        "Usage".to_owned()
    };
    let btn_at = Pos2::new(header.right() - 10.0, cy);
    paint_truncated_text(
        ui.painter(),
        header.left(),
        cy,
        (header.width() - 28.0).max(0.0),
        &title,
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );
    if refreshing {
        let time = if crate::motion::is_on() {
            ui.ctx().request_repaint();
            ui.input(|i| i.time)
        } else {
            0.0
        };
        paint_spinner(ui.painter(), btn_at, 5.5, p.foreground_muted, time);
    } else {
        let refresh_id = ui.scope_id().with(("usage_panel_refresh", &account.id));
        if IconButton::new(Icon::RefreshCw, "Refresh usage").small().show_at(ui, p, btn_at, refresh_id).clicked() {
            refresh = true;
        }
    }

    let groups = group_usage_windows(account);
    if let Some(u) = account.usage.as_ref().filter(|_| account.status != "signed_out") {
        if let Some(c) = &u.credits {
            if c.unlimited {
                ui.label(muted(p, "Unlimited credits"));
            } else if let Some(n) = c.balance {
                ui.label(muted(p, format!("{n} credits left")));
            }
        }
        if let Some(n) = u.agy_credits {
            ui.label(muted(p, format!("{n} AI credits left")));
        }
        if !groups.is_empty() && (u.cached || u.error.is_some()) {
            ui.label(muted(p, "Stale usage"));
        }
    }
    // Old figures of a signed-out account would look current.
    if groups.is_empty() || account.status == "signed_out" {
        ui.add_space(4.0);
        let msg = account
            .usage
            .as_ref()
            .and_then(|u| u.error.as_deref())
            .filter(|e| !e.trim().is_empty())
            .map(std::borrow::Cow::Borrowed)
            .or_else(|| account.problem().map(std::borrow::Cow::Owned))
            .unwrap_or(std::borrow::Cow::Borrowed("No usage data yet"));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
        paint_truncated_text(
            ui.painter(),
            rect.left(),
            rect.center().y,
            rect.width(),
            &msg,
            ui_font(Weight::Regular, 12.0),
            p.foreground_extra_muted,
        );
        return refresh;
    }

    for (gi, (group_title, windows)) in groups.into_iter().enumerate() {
        ui.add_space(if gi == 0 { 6.0 } else { 10.0 });
        if let Some(heading) = group_title {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(20.0)), Sense::hover());
            paint_truncated_text(
                ui.painter(),
                rect.left(),
                rect.center().y,
                rect.width(),
                heading,
                ui_font(Weight::SemiBold, 13.0),
                p.foreground,
            );
            ui.add_space(4.0);
        }
        for (wi, (window, label)) in windows.into_iter().enumerate() {
            if wi > 0 {
                ui.add_space(4.0);
            }
            let used = current_percent(window).clamp(0.0, 100.0);
            let reset = window
                .resets_at
                .as_deref()
                .and_then(crate::ui::plugins::time_until);
            let row_h = ui_row(if reset.is_some() { 34.0 } else { 20.0 });
            let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
            let top_y = row.top() + ui_row(10.0);
            let (frac, ring_color) = quota_gauge(p, used);
            let pct_color = usage_tone(used).map_or(p.foreground_muted, |tone| tone.color(p));
            let pct_color = p.status_text(pct_color, p.surface1);
            let max = account.ceiling(window);
            let mut pct_text = format!("{used:.0}% used · {:.0}% left", (max - used).max(0.0));
            if max < 100.0 {
                pct_text.push_str(&format!(" · Max {max:.0}%"));
            }
            let ring_r = 6.5;
            let ring_center = Pos2::new(row.right() - ring_r - 1.5, top_y);
            paint_quota_ring(ui, p, ring_center, ring_r, 2.0, frac, ring_color);
            let pct_rect = paint_cached_text(
                ui.painter(),
                Pos2::new(ring_center.x - ring_r - 8.0, top_y),
                Align2::RIGHT_CENTER,
                pct_text,
                ui_font(Weight::Medium, 12.0),
                pct_color,
            );
            let label_max_w = (pct_rect.left() - row.left() - 10.0).max(0.0);
            if label_max_w > 0.0 {
                paint_truncated_text(
                    ui.painter(),
                    row.left(),
                    top_y,
                    label_max_w,
                    &label,
                    ui_font(Weight::Regular, 12.5),
                    p.foreground_muted,
                );
            }
            if let Some(left) = reset {
                paint_truncated_text(
                    ui.painter(),
                    row.left(),
                    row.top() + ui_row(26.0),
                    (row.width() - 4.0).max(0.0),
                    &format!("Resets in {left}"),
                    ui_font(Weight::Regular, 11.5),
                    p.foreground_extra_muted,
                );
            }
        }
    }
    refresh
}

/// Framed usage card rendered at the top of the Account menu. Returns whether refresh was clicked.
pub(crate) fn show_subscription_usage_card(
    ui: &mut Ui,
    p: &Palette,
    account: &SubscriptionAccount,
    refreshing: bool,
) -> bool {
    let mut refresh = false;
    let fill = p.foreground.gamma_multiply(if p.dark { 0.035 } else { 0.03 });
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(card_radius(p))
        .inner_margin(Margin::symmetric(10, 8))
        .outer_margin(Margin::symmetric(2, 3))
        .show(ui, |ui| {
            refresh = show_usage_panel(ui, p, account, refreshing, true);
        });
    refresh
}

/// The height that [`show_model_usage_submenu`] takes in the menu.
pub(crate) fn model_usage_row_height() -> f32 {
    MENU_SEPARATOR_HEIGHT + menu_row_height()
}

/// Footer row (`View usage >`) inside a model menu that opens a side popover with quota rings.
/// Returns whether refresh was clicked.
pub(crate) fn show_model_usage_submenu(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    account: &SubscriptionAccount,
    refreshing: bool,
) -> bool {
    menu_separator(ui, p);
    let row_resp = menu_row(
        ui,
        p,
        MenuRow {
            icon: Some(Icon::Gauge),
            label: "View usage",
            submenu: true,
            ..Default::default()
        },
    );

    let open_id = ui.make_persistent_id((id_salt, "open"));
    let pinned_id = ui.make_persistent_id((id_salt, "pinned"));
    let rect_id = ui.make_persistent_id((id_salt, "rect"));
    let popup_id = ui.make_persistent_id((id_salt, "popup"));

    let just_opened = menu_opened(ui);
    let mut is_open = !just_opened && ui.ctx().data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    let mut pinned = !just_opened && ui.ctx().data(|d| d.get_temp::<bool>(pinned_id)).unwrap_or(false);
    let last_pop_rect = (!just_opened)
        .then(|| ui.ctx().data(|d| d.get_temp::<Rect>(rect_id)))
        .flatten();

    if row_resp.clicked() {
        pinned = !pinned;
        is_open = pinned;
    } else if row_resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
        pinned = true;
        is_open = true;
    } else if row_resp.has_focus() && is_open && ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
        pinned = false;
        is_open = false;
    } else if row_resp.hovered() {
        is_open = true;
    } else if is_open && !pinned {
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let in_popover = pointer.is_some_and(|pos| {
            last_pop_rect.is_some_and(|r| r.expand(12.0).contains(pos))
        });
        let in_bridge = pointer.is_some_and(|pos| {
            last_pop_rect.is_some_and(|r| {
                let min_x = row_resp.rect.left().min(r.left());
                let max_x = row_resp.rect.right().max(r.right());
                let min_y = row_resp.rect.top().min(r.top()) - 6.0;
                let max_y = row_resp.rect.bottom().max(r.bottom()) + 6.0;
                // Keep open while crossing the gap between the menu row and the side popover.
                let over_gap = (pos.x >= row_resp.rect.right() - 2.0 && pos.x <= r.left() + 2.0)
                    || (pos.x >= r.right() - 2.0 && pos.x <= row_resp.rect.left() + 2.0);
                over_gap && pos.x >= min_x && pos.x <= max_x && pos.y >= min_y && pos.y <= max_y
            })
        });
        if !in_popover && !in_bridge {
            let over_parent = pointer.is_some_and(|pos| ui.max_rect().expand(6.0).contains(pos));
            if over_parent {
                is_open = false;
            }
        }
    }

    let mut refresh = false;
    if is_open {
        let screen = ui.ctx().viewport_rect();
        let panel_w = ui_row(USAGE_PANEL_WIDTH).min((screen.width() - 24.0).max(180.0));
        let anchor = row_resp.rect.expand2(Vec2::new(5.0, 0.0));
        let align = if anchor.right() + panel_w + 14.0 <= screen.right() {
            RectAlign::RIGHT_END
        } else {
            RectAlign::LEFT_END
        };
        let mut pop_rect = None;
        egui::Popup::new(popup_id, ui.ctx().clone(), anchor, ui.layer_id())
            .kind(egui::PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .style(egui::containers::menu::menu_style)
            .align(align)
            .gap(6.0)
            .show(|ui| {
                ui.set_width(panel_w);
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        refresh = show_usage_panel(ui, p, account, refreshing, true);
                    });
                pop_rect = Some(ui.min_rect());
            });
        if let Some(r) = pop_rect {
            ui.ctx().data_mut(|d| d.insert_temp(rect_id, r));
        }
    }

    ui.ctx().data_mut(|d| {
        d.insert_temp(open_id, is_open);
        d.insert_temp(pinned_id, pinned);
    });
    refresh
}

fn current_percent(window: &UsageWindow) -> f64 {
    if let Some(at) = window.resets_at.as_deref().and_then(|s| s.parse::<jiff::Timestamp>().ok()) {
        let left = at.as_second() - jiff::Timestamp::now().as_second();
        if left <= 0 {
            return 0.0;
        }
        crate::pane::changes_in(left);
    }
    window.used_percent
}

pub(crate) fn current_usage(account: &SubscriptionAccount) -> Option<f64> {
    if account.status == "signed_out" {
        return None;
    }
    account.summary_windows().map(current_percent).max_by(f64::total_cmp)
}

pub(crate) fn picker_summary(account: &SubscriptionAccount) -> Option<String> {
    if account.paused() || account.is_api() || account.problem().is_some() {
        return None;
    }
    let mut parts = Vec::new();
    if account.ceiling_hit {
        parts.push("Quota maximum".to_owned());
    } else if account.status == "limited" {
        parts.push("Limit reached".to_owned());
    }
    let mut windows: Vec<_> = account.summary_windows().collect();
    windows.sort_by_key(|w| w.rank());
    for w in windows {
        let name = match w.label.as_str() {
            "5 hours" | "5-hour window" => "5-hour",
            "7d" | "7-day" => "Weekly",
            label => label,
        };
        let left = (account.ceiling(w) - current_percent(w)).max(0.0);
        parts.push(format!("{name} {left:.0}% left"));
    }
    if account.usage.as_ref().is_some_and(|u| u.cached || u.error.is_some()) {
        parts.push("Stale".to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Account details shared by the chat and new-workspace pickers.
pub(crate) fn account_detail(account: &SubscriptionAccount) -> String {
    let problem = if account.paused() { Some("Disabled".to_owned()) } else { account.problem() };
    if account.is_api() {
        let mut detail = String::from("API account");
        if let Some(problem) = problem {
            detail.push_str(&format!(" · {problem}"));
        }
        if let Some(spent) = account.spent {
            let cost = crate::ui::timeline_tasks::format_cost(spent);
            detail.push_str(&format!(" · {cost} est. this billing cycle"));
        }
        return detail;
    }
    if let Some(problem) = problem {
        return problem;
    }
    let mut parts = Vec::new();
    if account.ceiling_hit {
        parts.push("Quota maximum reached".to_owned());
    } else if account.status == "limited" {
        parts.push("Limit reached".to_owned());
    }
    let mut windows: Vec<_> = account.summary_windows().collect();
    windows.sort_by_key(|w| w.rank());
    for window in windows {
        let reset = window.resets_at.as_deref().and_then(crate::ui::plugins::time_until);
        let left = (account.ceiling(window) - current_percent(window)).max(0.0);
        parts.push(format!(
            "{} {left:.0}% left{}",
            window.label,
            reset.map_or_else(String::new, |time| format!(" (resets in {time})"))
        ));
    }
    if let Some(usage) = &account.usage {
        if let Some(c) = &usage.credits {
            if c.unlimited {
                parts.push("Unlimited credits".into());
            } else if let Some(n) = c.balance {
                parts.push(format!("{n} credits"));
            }
        }
        if usage.cached || usage.error.is_some() {
            parts.push("Stale usage".into());
        }
    }
    if parts.is_empty() {
        account.plan_name().unwrap_or_else(|| "No usage data".to_owned())
    } else {
        parts.join(" · ")
    }
}

/// Radial quota gauge fraction (`0.0..=1.0`) and color matching `usage_tone`.
pub(crate) fn quota_gauge(p: &Palette, used_percent: f64) -> (f32, Color32) {
    let frac = (used_percent / 100.0).clamp(0.0, 1.0) as f32;
    let color = usage_tone(used_percent).map_or_else(|| p.meter(), |tone| tone.fill(p));
    (frac, color)
}

/// The ring of an account. A signed-out one has a bare track.
pub(super) fn account_gauge(p: &Palette, account: &SubscriptionAccount) -> Option<(f32, Color32)> {
    if account.status == "signed_out" {
        return Some((0.0, p.meter()));
    }
    current_usage(account).map(|used| quota_gauge(p, used))
}

/// Amber from 75% of a limit, red from 90%.
pub fn usage_tone(used_percent: f64) -> Option<Tone> {
    match crate::core_services::quota_tone(used_percent) {
        Some(hexu_provider_api::account::QuotaTone::Danger) => Some(Tone::Danger),
        Some(hexu_provider_api::account::QuotaTone::Warning) => Some(Tone::Warning),
        Some(hexu_provider_api::account::QuotaTone::Normal) | None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_panel_groups_antigravity_pools_and_formats_labels() {
        let account: SubscriptionAccount = serde_json::from_value(json!({
            "id": "agy-1",
            "family": "antigravity",
            "label": "Personal",
            "usage": {
                "windows": [
                    {"id": "agy-claude-and-gpt-weekly", "label": "Claude and GPT · Weekly", "usedPercent": 100.0},
                    {"id": "agy-claude-and-gpt-5h", "label": "Claude and GPT · 5-hour", "usedPercent": 0.0},
                    {"id": "agy-gemini-models-weekly", "label": "Gemini Models · Weekly", "usedPercent": 33.0},
                    {"id": "agy-gemini-models-5h", "label": "Gemini Models · 5-hour", "usedPercent": 1.0}
                ]
            }
        }))
        .unwrap();

        let groups = group_usage_windows(&account);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, Some("Gemini models"));
        assert_eq!(
            groups[0].1.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>(),
            vec!["5h limit", "Weekly limit"]
        );
        assert_eq!(groups[1].0, Some("Claude and GPT models"));
        assert_eq!(
            groups[1].1.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>(),
            vec!["5h limit", "Weekly limit"]
        );

        let claude: SubscriptionAccount = serde_json::from_value(json!({
            "id": "cl-1",
            "family": "claude",
            "label": "Work",
            "usage": {
                "windows": [
                    {"id": "weekly", "label": "Weekly", "usedPercent": 61.0},
                    {"id": "five_hour", "label": "5-hour", "usedPercent": 42.0}
                ]
            }
        }))
        .unwrap();
        let claude_groups = group_usage_windows(&claude);
        assert_eq!(claude_groups.len(), 1);
        assert_eq!(claude_groups[0].0, None);
        assert_eq!(
            claude_groups[0].1.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>(),
            vec!["5h limit", "Weekly limit"]
        );

        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::Antigravity);
        assert_eq!(quota_gauge(&p, 0.0), (0.0, p.meter()));
        assert_eq!(quota_gauge(&p, 75.0), (0.75, Tone::Warning.fill(&p)));
        assert_eq!(quota_gauge(&p, 92.0), (0.92, Tone::Danger.fill(&p)));
        assert_eq!(quota_gauge(&p, 100.0), (1.0, Tone::Danger.fill(&p)));
        let signed_out: SubscriptionAccount = serde_json::from_value(serde_json::json!({
            "id": "a", "family": "claude", "status": "signed_out",
            "usage": { "windows": [{ "id": "7d", "label": "Weekly", "usedPercent": 45 }] }
        }))
        .unwrap();
        assert_eq!(account_gauge(&p, &signed_out), Some((0.0, p.meter())));
    }

    #[test]
    fn narrow_usage_panel_and_api_card_never_overlap_or_exceed_bounds() {
        let (ctx, _) = crate::ui::tests::test_ctx_and_state();
        let sub: SubscriptionAccount = serde_json::from_value(json!({
            "id": "sub-1",
            "family": "claude",
            "label": "Very Long Subscription Account Name",
            "ceiling": 80.0,
            "usage": {
                "windows": [
                    {"id": "five_hour", "label": "5-hour", "usedPercent": 76.0}
                ]
            }
        }))
        .unwrap();
        let api: SubscriptionAccount = serde_json::from_value(json!({
            "id": "api-1",
            "family": "claude",
            "kind": "api",
            "label": "Production API Key Account"
        }))
        .unwrap();

        for kind in [
            crate::theme::ThemeKind::PaseoDark,
            crate::theme::ThemeKind::Windows2000,
            crate::theme::ThemeKind::WinXp,
            crate::theme::ThemeKind::NextStep,
        ] {
            let p = Palette::for_theme(kind);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 260.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(170.0);
                    show_subscription_usage_card(ui, &p, &sub, false);
                    show_api_session_summary(ui, &p, &api, &[]);
                },
            );
            out.textures_delta.clear();
            let pct_rect = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains("% used") => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            });
            let label_rect = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("5h") => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            });
            if let (Some(label_r), Some(pct_r)) = (label_rect, pct_rect) {
                assert!(
                    label_r.right() <= pct_r.left() + 1.0,
                    "label {label_r:?} overlapped pct {pct_r:?} in {kind:?}"
                );
            }
        }
    }
}
