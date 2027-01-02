use super::pills::{Pill, fit_pills, lengthen_pill};
use crate::icons::Icon;
use crate::plugins::{SubscriptionAccount, UsageWindow, quota_window_label};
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
use std::borrow::Cow;

pub(crate) const USAGE_PANEL_WIDTH: f32 = 272.0;

pub(super) fn api_session_metrics(
    metrics: &[crate::protocol::AgentMetric],
) -> [(&'static str, Option<Cow<'_, str>>); 2] {
    let value = |label| {
        metrics.iter().find(|metric| metric.label == label).map(|metric| metric.value.as_str())
    };
    let tokens = value("Total tokens").or_else(|| value("Tokens")).map(|raw| {
        raw.trim().parse::<u64>().ok().map_or(Cow::Borrowed(raw), |count| {
            Cow::Owned(crate::display::format_tokens(count))
        })
    });
    let cost = value("Cost").map(|raw| {
        raw.trim().strip_prefix('$')
            .and_then(|number| number.parse::<f64>().ok())
            .filter(|amount| amount.is_finite())
            .map_or(Cow::Borrowed(raw), |amount| Cow::Owned(crate::display::format_cost(amount)))
    });
    [("Tokens", tokens), ("Cost", cost)]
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
    painter.rect_filled(card, CornerRadius::same(7), p.accent_tint(0.09));
    painter.rect_stroke(
        card,
        CornerRadius::same(7),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );
    let left = card.left() + 10.0;
    let title_y = card.top() + ui_row(12.0);
    paint_icon(ui, Icon::KeyRound, Pos2::new(left + 6.0, title_y), 12.0, p.accent_bright);
    paint_truncated_text(
        painter, left + 19.0, title_y, card.width() - 39.0,
        &format!("This chat · {}", account.label), ui_font(Weight::Medium, 11.0), p.foreground,
    );
    if count == 0 {
        painter.text(
            Pos2::new(left, card.top() + ui_row(32.0)), egui::Align2::LEFT_CENTER,
            "No session usage reported", ui_font(Weight::Regular, 11.0), p.foreground_muted,
        );
        return;
    }
    let cell_width = (card.width() - 20.0) / count as f32;
    for (index, (label, value)) in metrics.into_iter()
        .filter_map(|(label, value)| value.map(|value| (label, value)))
        .enumerate()
    {
        let x = left + index as f32 * cell_width;
        painter.text(
            Pos2::new(x, card.top() + ui_row(33.0)), egui::Align2::LEFT_CENTER,
            label, ui_font(Weight::Regular, 11.0), p.foreground_muted,
        );
        paint_truncated_text(
            painter, x, card.top() + ui_row(51.0), cell_width - 6.0, value.as_ref(),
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

/// Drops the pool prefix when the same name appears in a section heading.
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
    if raw != window.label.trim() {
        quota_window_label(raw).to_owned()
    } else {
        window.display_label().to_owned()
    }
}

pub(crate) fn usage_supplements(usage: &crate::plugins::AccountUsage) -> impl Iterator<Item = (Tone, String)> {
    let mut credits_text = None;
    let mut agy = None;
    let mut extra_text = None;
    if let Some(credits) = &usage.credits {
        let text = if credits.unlimited {
            "Unlimited credits".into()
        } else {
            credits.balance.map_or_else(|| "Credits available".into(), |n| format!("{n} credits left"))
        };
        credits_text = Some((Tone::Info, text));
    }
    if let Some(n) = usage.agy_credits {
        agy = Some((
            Tone::Info,
            format!("{n} AI credits left{}", if usage.agy_credits_cached { " (cached)" } else { "" }),
        ));
    }
    if let Some(extra) = usage.extra_usage.as_ref().filter(|e| e.enabled) {
        let code = extra.currency.as_deref().unwrap_or_default();
        let scale = if matches!(code, "JPY" | "KRW") { 1.0 } else { 100.0 };
        let mut text = "Extra usage on".to_owned();
        if let Some(spend) = extra.spend {
            text.push_str(&format!(" · {:.2} {code} spent", spend / scale));
        }
        if let Some(limit) = extra.limit {
            text.push_str(&format!(" of {:.2} {code}", limit / scale));
        }
        extra_text = Some((Tone::Neutral, text));
    }
    [credits_text, agy, extra_text].into_iter().flatten()
}

/// Paints quota windows, credit balances, and reset countdowns.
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

    if let Some(plan) = account.plan_name() {
        crate::ui::widgets::badge(ui, p, Tone::Neutral, &plan);
    }
    if let Some(u) = account.usage.as_ref().filter(|_| account.problem().is_none()) {
        for (tone, text) in usage_supplements(u) {
            ui.label(muted(p, text).color(tone.color(p)));
        }
        if u.cached || u.error.is_some() {
            ui.label(muted(p, "Stale usage"));
        }
    }
    let groups = group_usage_windows(account);
    // Old figures of a signed-out account would look current.
    if groups.is_empty() || account.problem().is_some() {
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
            let used = current_percent(window);
            let reset = window
                .resets_at
                .as_deref()
                .and_then(crate::ui::plugins::time_until);
            let max = account.ceiling(window);
            let row_h = ui_row(if reset.is_some() || max < 100.0 { 34.0 } else { 20.0 });
            let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
            let top_y = row.top() + ui_row(10.0);
            let (frac, ring_color) = quota_gauge(p, used);
            let pct_color = usage_tone(used).map_or(p.foreground_muted, |tone| tone.color(p));
            let pct_color = p.status_text(pct_color, p.surface1);
            let pct_text = format!("{used:.0}% used");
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
            let label_max_w = (pct_rect.left() - row.left() - 10.0).max(40.0);
            paint_truncated_text(
                ui.painter(),
                row.left(),
                top_y,
                label_max_w,
                &label,
                ui_font(Weight::Regular, 12.5),
                p.foreground_muted,
            );
            let reset = reset.map(|left| format!("Resets in {left}"));
            let cap = (max < 100.0).then(|| format!("Max {max:.0}%"));
            match (reset, cap) {
                (None, None) => {}
                (reset, cap) => {
                    let detail = [reset, cap].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                    paint_truncated_text(
                        ui.painter(),
                        row.left(),
                        row.top() + ui_row(26.0),
                        row.width() - 4.0,
                        &detail,
                        ui_font(Weight::Regular, 11.5),
                        p.foreground_extra_muted,
                    );
                }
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
        .corner_radius(CornerRadius::same(7))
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
        let anchor = row_resp.rect.expand2(Vec2::new(5.0, 0.0));
        let align = if anchor.right() + USAGE_PANEL_WIDTH + 14.0 <= screen.right() {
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
                ui.set_width(USAGE_PANEL_WIDTH);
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

pub(crate) fn current_percent(window: &UsageWindow) -> f64 {
    let now = jiff::Timestamp::now().as_second();
    if let Some(at) = window.reset_second().filter(|&at| at > now) {
        crate::pane::changes_in(at - now);
    }
    window.used_at(now)
}

pub(crate) fn current_usage(account: &SubscriptionAccount) -> Option<f64> {
    if account.is_api() || account.paused() || account.problem().is_some() {
        return None;
    }
    account.summary_windows().map(current_percent).max_by(f64::total_cmp)
}

/// "5h" or "7d". A window of unknown length keeps its name.
fn short_window_label(window: &UsageWindow) -> String {
    let label = usage_window_display_label(window, true);
    match (label.as_str(), window.minutes) {
        ("5-hour", _) => "5h".into(),
        ("Daily", _) => "1d".into(),
        ("Weekly", _) => "7d".into(),
        ("Monthly", _) => "30d".into(),
        (_, Some(minutes)) if minutes >= 1440.0 => format!("{:.0}d", minutes / 1440.0),
        (_, Some(minutes)) if minutes >= 60.0 => format!("{:.0}h", minutes / 60.0),
        (_, Some(minutes)) if minutes >= 1.0 => format!("{minutes:.0}m"),
        _ => label,
    }
}

type TextColors = Vec<(usize, Color32)>;

/// `name 5h 12% | 7d 40%`, and the byte offsets where its colors start.
fn limits_text(p: &Palette, name: &str, limits: &[(String, f64)]) -> (String, TextColors) {
    let (mut text, mut colors) = (name.to_owned(), Vec::new());
    let figure = p.foreground_muted.lerp_to_gamma(p.foreground, 0.5);
    for (i, (label, used)) in limits.iter().enumerate() {
        colors.push((text.len(), p.foreground_extra_muted));
        text.push_str(if i > 0 { " | " } else { " " });
        text.push_str(label);
        text.push(' ');
        colors.push((text.len(), usage_tone(*used).map_or(figure, |tone| tone.color(p))));
        text.push_str(&format!("{used:.0}%"));
    }
    (text, colors)
}

/// [`fit_pills`] for a row whose pill `at` shows the limits of `account`: all of them if no other pill
/// loses text for it, else the highest. Returns the widths and the colors of that pill's text.
pub(crate) fn fit_account_pill(
    ui: &Ui,
    p: &Palette,
    pills: &mut [Pill<'_>],
    at: Option<usize>,
    account: Option<&SubscriptionAccount>,
) -> (Vec<f32>, TextColors) {
    let (Some(at), Some(account)) = (at, account.filter(|account| current_usage(account).is_some())) else {
        return (fit_pills(ui, pills), Vec::new());
    };
    let mut windows: Vec<_> = account.summary_windows().collect();
    windows.sort_by_key(|w| w.rank());
    let limits: Vec<_> = windows.into_iter().map(|w| (short_window_label(w), current_percent(w))).collect();
    let highest = limits.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(std::slice::from_ref).unwrap_or_default();
    let (text, colors) = limits_text(p, &account.label, highest);
    let (all, all_colors) = limits_text(p, &account.label, &limits);
    let pill = &mut pills[at];
    pill.text = text.into();
    pill.tint = None;
    // The pill does not say whether the figures are used or left.
    pill.tooltip = pill.tooltip.replacen('\n', &format!("\nUsed:{}\n", &all[account.label.len()..]), 1);
    let mut widths = fit_pills(ui, pills);
    if lengthen_pill(ui, &mut widths, at, &all) {
        pills[at].text = all.into();
        return (widths, all_colors);
    }
    (widths, colors)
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
        let name = w.display_label();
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
    account_details(account, " · ")
}

pub(crate) fn account_tooltip(account: &SubscriptionAccount) -> String {
    account_details(account, "\n")
}

fn account_details(account: &SubscriptionAccount, separator: &str) -> String {
    let problem = if account.paused() { Some("Disabled".to_owned()) } else { account.problem() };
    if account.is_api() {
        let mut detail = String::from("API account");
        if let Some(problem) = problem {
            detail.push_str(&format!("{separator}{problem}"));
        }
        if let Some(spent) = account.spent {
            let cost = crate::display::format_cost(spent);
            detail.push_str(&format!("{separator}{cost} est. this billing cycle"));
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
            window.display_label(),
            reset.map_or_else(String::new, |time| format!(" (resets in {time})"))
        ));
    }
    if let Some(usage) = &account.usage {
        parts.extend(usage_supplements(usage).map(|(_, text)| text));
        if usage.cached || usage.error.is_some() {
            parts.push("Stale usage".into());
        }
    }
    if let Some(plan) = account.plan_name() {
        parts.push(plan);
    }
    if parts.is_empty() {
        "No usage data".to_owned()
    } else {
        parts.join(separator)
    }
}

/// Radial quota gauge fraction (`0.0..=1.0`) and color matching `usage_tone`.
pub(crate) fn quota_gauge(p: &Palette, used_percent: f64) -> (f32, Color32) {
    let frac = (used_percent / 100.0).clamp(0.0, 1.0) as f32;
    let color = usage_tone(used_percent).map_or_else(|| p.meter(), |tone| tone.fill(p));
    (frac, color)
}

/// The ring of an account. A signed-out one has a bare track.
pub(in crate::ui) fn account_gauge(p: &Palette, account: &SubscriptionAccount) -> Option<(f32, Color32)> {
    if account.status == "signed_out" {
        return Some((0.0, p.meter()));
    }
    current_usage(account).map(|used| quota_gauge(p, used))
}

/// Amber from 75% of a limit, red from 90%.
pub fn usage_tone(used_percent: f64) -> Option<Tone> {
    if used_percent >= 90.0 {
        Some(Tone::Danger)
    } else if used_percent >= 75.0 {
        Some(Tone::Warning)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_session_metrics_share_number_formatting_and_keep_qualified_values() {
        let mut metrics: Vec<crate::protocol::AgentMetric> = serde_json::from_value(json!([
            {"label": "Total tokens", "value": "12400"},
            {"label": "Cost", "value": "$0.004"}
        ])).unwrap();
        let [(_, tokens), (_, cost)] = api_session_metrics(&metrics);
        assert_eq!(tokens.as_deref(), Some("12.4k"));
        assert_eq!(cost.as_deref(), Some("<$0.01"));

        metrics[0].label = "Tokens".into();
        metrics[0].value = "2k in · 1k out".into();
        assert_eq!(api_session_metrics(&metrics)[0].1.as_deref(), Some("2k in · 1k out"));
    }

    #[test]
    fn provider_accounts_share_quota_copy_and_thresholds() {
        for (family, label, expected) in [
            ("claude", "5 hours", "5-hour"),
            ("codex", "7d", "Weekly"),
            ("antigravity", "Weekly limit", "Weekly"),
            ("opencode", "daily limit", "Daily"),
            ("grok", "weekly", "Weekly"),
            ("pi", "24h", "Daily"),
            ("omp", "5h", "5-hour"),
            ("microagent", "30d", "Monthly"),
            ("glm", "7-day", "Weekly"),
            ("kimi", "5-hour window", "5-hour"),
            ("minimax", "5-hour", "5-hour"),
            ("openrouter", "monthly limit", "Monthly"),
            ("codex-cloud", "weekly", "Weekly"),
        ] {
            let id = if family == "antigravity" { "agy-gemini-weekly" } else { "primary" };
            let mut account: SubscriptionAccount = serde_json::from_value(json!({
                "id": "a", "family": family, "label": "Work", "status": "ready", "plan": "pro",
                "usage": {
                    "windows": [
                        {"id": id, "label": label, "usedPercent": 79},
                        {"id": "secondary", "label": "Monthly", "usedPercent": 92}
                    ],
                    "credits": {"balance": 5}
                }
            })).unwrap();
            assert_eq!(group_usage_windows(&account)[0].1[0].1, expected, "{family}");
            let detail = account_detail(&account);
            assert!(detail.contains(&format!("{expected} 21% left")), "{family}: {detail}");
            assert!(detail.contains("5 credits left · Pro"), "{family}: {detail}");
            let used = current_usage(&account).unwrap();
            if family == "antigravity" {
                assert_eq!(usage_tone(used), Some(Tone::Warning));
            } else {
                assert_eq!(usage_tone(used), Some(Tone::Danger));
            }
            account.status = "expired".into();
            assert_eq!(current_usage(&account), None);
            assert_eq!(account_detail(&account), "Expired");
            account.status = "ready".into();
            account.auth = "api".into();
            assert_eq!(current_usage(&account), None);
            assert_eq!(account_detail(&account), "API account");
        }
    }

    #[test]
    fn account_card_renders_multi_window_usage_with_explicit_direction() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let account: SubscriptionAccount = serde_json::from_value(json!({
            "id": "work",
            "family": "codex",
            "label": "Work",
            "plan": "pro",
            "quotaCeilings": {"five_hour": 80},
            "usage": {
                "windows": [
                    {"id": "five_hour", "label": "Session", "usedPercent": 75},
                    {"id": "weekly", "label": "7d", "usedPercent": 90}
                ],
                "credits": {"balance": 10},
                "extraUsage": {"enabled": true, "spend": 120, "limit": 500, "currency": "USD"}
            }
        })).unwrap();
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(USAGE_PANEL_WIDTH);
            show_subscription_usage_card(ui, &state.palette, &account, false);
        });
        let texts: Vec<_> = output.shapes.iter().filter_map(|item| match &item.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        }).collect();
        for expected in ["Usage · Work", "Pro", "10 credits left", "5-hour", "75% used", "Max 80%", "Weekly", "90% used"] {
            assert!(texts.contains(&expected), "missing {expected}: {texts:?}");
        }
        assert!(texts.iter().any(|text| text.contains("Extra usage on")));
        assert_eq!(
            account_tooltip(&account),
            "5-hour 5% left\nWeekly 10% left\n10 credits left\nExtra usage on · 1.20 USD spent of 5.00 USD\nPro"
        );
        output.drop_without_applying_deltas();
    }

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
            vec!["5-hour", "Weekly"]
        );
        assert_eq!(groups[1].0, Some("Claude and GPT models"));
        assert_eq!(
            groups[1].1.iter().map(|(_, label)| label.as_str()).collect::<Vec<_>>(),
            vec!["5-hour", "Weekly"]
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
            vec!["5-hour", "Weekly"]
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
    fn limits_have_short_names_in_order_and_only_a_high_one_is_colored() {
        let p = &crate::ui::tests::test_ctx_and_state().1.palette;
        let pill = |windows: serde_json::Value| {
            let account: SubscriptionAccount = serde_json::from_value(json!({
                "label": "Work", "family": "codex", "status": "ready", "usage": {"windows": windows}
            })).unwrap();
            let (ctx, _) = crate::ui::tests::test_ctx_and_state();
            let mut shown = None;
            let output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(600.0);
                let mut pills = [Pill {
                    icon: Icon::CircleUserRound, brand: None, text: "Work".into(), tooltip: "Account: Work\nPro".into(),
                    tint: None, gauge: None,
                }];
                let (_, colors) = fit_account_pill(ui, p, &mut pills, Some(0), Some(&account));
                let [pill] = pills;
                shown = Some((pill.text.into_owned(), colors, pill.tooltip));
            });
            output.drop_without_applying_deltas();
            shown.unwrap()
        };
        let (text, colors, tooltip) = pill(json!([
            {"id": "seven_day", "usedPercent": 80}, {"id": "five_hour", "label": "Session", "usedPercent": 12.4}
        ]));
        assert_eq!(text, "Work 5h 12% | 7d 80%");
        assert_eq!(tooltip, "Account: Work\nUsed: 5h 12% | 7d 80%\nPro");
        let parts: Vec<_> = colors.iter().map(|&(at, color)| (&text[at..], color)).collect();
        assert_eq!(parts, [
            (" 5h 12% | 7d 80%", p.foreground_extra_muted),
            ("12% | 7d 80%", p.foreground_muted.lerp_to_gamma(p.foreground, 0.5)),
            (" | 7d 80%", p.foreground_extra_muted),
            ("80%", Tone::Warning.color(p)),
        ]);

        for (windows, expected) in [
            (json!([{"id": "seven_day", "usedPercent": 40}]), "Work 7d 40%"),
            (json!([{"id": "primary", "usedPercent": 7, "minutes": 180}]), "Work 3h 7%"),
            (json!([{"id": "primary", "usedPercent": 7, "minutes": 43800}]), "Work 30d 7%"),
            (json!([{"id": "primary", "usedPercent": 7}]), "Work Limit 7%"),
            (json!([
                {"id": "five_hour", "usedPercent": 95, "resetsAt": "2020-01-01T00:00:00Z"},
                {"id": "seven_day", "usedPercent": 40}
            ]), "Work 5h 0% | 7d 40%"),
            (json!([]), "Work"),
        ] {
            assert_eq!(pill(windows).0, expected);
        }
    }
}
