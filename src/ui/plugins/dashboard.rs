//! Provider groups and their visible account rows.

use super::*;
use crate::accounts::Editor;
use crate::plugins::SubscriptionsStateView;
use crate::display::calendar_date;
use crate::ui::widgets::{
    MenuRow, menu_caption, menu_row, menu_separator, paint_meter_mark, paint_provider,
};
use serde_json::Value;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Sort {
    #[default]
    Priority,
    Room,
    Reset,
    Cost,
    Custom,
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Display {
    table: bool,
    filter: &'static str,
    sort: Sort,
    folded: Vec<String>,
}

#[derive(Default)]
pub struct Dashboard {
    display: Display,
    key: Option<(u64, Display, usize, u32, i64, u64)>,
    rows: Vec<Row>,
    ready: usize,
    total: usize,
    planning: bool,
    order_requested: bool,
    plan: Vec<(i64, String)>,
}

fn hash_order(order: &Value) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = crate::ui::widgets::FxHasher::default();
    if let Some(map) = order.as_object() {
        for (family, ids) in map {
            family.hash(&mut hasher);
            if let Some(arr) = ids.as_array() {
                arr.len().hash(&mut hasher);
                for id in arr {
                    id.as_str().unwrap_or_default().hash(&mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

struct Row {
    top: f32,
    height: f32,
    /// The space at the end of `height`.
    gap: f32,
    content: Content,
}

enum Content {
    Provider { family: String, count: usize, average: Option<f64>, next: String },
    Cards(Vec<usize>),
}

fn timestamp(s: &str) -> Option<i64> {
    Some(s.parse::<jiff::Timestamp>().ok()?.as_second())
}

fn status(a: &SubscriptionAccount) -> &str {
    if a.status == "signed_out" {
        "signed_out"
    } else if a.paused() {
        "disabled"
    } else if a.ceiling_hit || a.limited_until.is_some() {
        "limited"
    } else {
        &a.status
    }
}

fn readings(a: &SubscriptionAccount) -> impl Iterator<Item = &UsageWindow> {
    a.usage.iter().filter(move |_| a.status != "signed_out" && !a.is_api()).flat_map(|u| &u.windows)
}

fn fresh(a: &SubscriptionAccount, now: i64) -> bool {
    a.usage
        .as_ref()
        .is_some_and(|u| !u.cached && u.error.is_none() && timestamp(&u.fetched_at).is_some_and(|at| now - at <= 1800))
        && readings(a).all(|w| w.resets_at.as_deref().is_none_or(|s| timestamp(s).is_some_and(|t| t > now)))
}

fn metric(a: &SubscriptionAccount, sort: Sort, now: i64) -> Option<f64> {
    if sort == Sort::Cost {
        return a.spent.or_else(|| api_month(a)?.cost).or_else(|| {
            let extra = a.usage.as_ref()?.extra_usage.as_ref()?;
            (extra.currency.as_deref() == Some("USD")).then_some(extra.spend? / 100.0)
        });
    }
    if status(a) == "limited" {
        if sort == Sort::Room {
            return Some(0.0);
        }
        if let Some(at) = a.limited_until.as_deref().and_then(timestamp).filter(|t| *t > now) {
            return Some(at as f64);
        }
    }
    if !fresh(a, now) || a.paused() {
        return None;
    }
    readings(a)
        .filter_map(|w| match sort {
            Sort::Room => Some((a.ceiling(w) - w.used_percent).max(0.0)),
            Sort::Reset => Some(timestamp(w.resets_at.as_deref()?)? as f64),
            _ => None,
        })
        .min_by(f64::total_cmp)
}

fn strategy(subs: &SubscriptionsStateView) -> &'static str {
    if !subs.balance_new_agents {
        return "default";
    }
    match subs.routing_strategy.as_str() {
        "weighted" => "weighted rotation",
        "soonest" => "soonest reset",
        "fill_first" => "fill first",
        _ => "available quota",
    }
}

#[derive(Default)]
struct Month {
    input: u64,
    cached: u64,
    writes: u64,
    output: u64,
    cost: Option<f64>,
    partial: bool,
    uncounted: u64,
}

fn api_month(a: &SubscriptionAccount) -> Option<Month> {
    let api = a.azure.as_ref().or(a.bedrock.as_ref())?;
    let mut month = Month::default();
    month.uncounted = api["usage"]["uncounted"].as_u64().unwrap_or_default();
    for (model, usage) in api["usage"]["models"].as_object().into_iter().flatten() {
        let price = &api["prices"][model];
        let count = |field: &str| usage[field].as_u64().unwrap_or_default();
        let input = count("input");
        let cached = count("cachedInput");
        let writes = count("cacheWrite");
        let output = count("output");
        month.input = month.input.saturating_add(input);
        month.cached = month.cached.saturating_add(cached);
        month.writes = month.writes.saturating_add(writes);
        month.output = month.output.saturating_add(output);
        let rate = price["input"].as_f64();
        for (tokens, per_million) in [
            (input.saturating_sub(cached).saturating_sub(writes), rate),
            (cached, price["cachedInput"].as_f64().or(rate)),
            (writes, price["cacheWrite"].as_f64().or(rate)),
            (output, price["output"].as_f64()),
        ] {
            if tokens == 0 {
                continue;
            }
            if let Some(rate) = per_million {
                *month.cost.get_or_insert(0.0) += tokens as f64 / 1e6 * rate;
            } else {
                month.partial = true;
            }
        }
    }
    month.cost = month.cost.filter(|n| n.is_finite());
    Some(month)
}

fn monthly_lines(month: Month, lines: &mut Vec<(Tone, String)>) {
    use crate::ui::timeline_tasks::format_tokens;
    if month.input > 0 || month.output > 0 {
        lines.push((
            Tone::Neutral,
            format!(
                "Monthly tokens · {} in · {} out · {} cached · {} written",
                format_tokens(month.input),
                format_tokens(month.output),
                format_tokens(month.cached),
                format_tokens(month.writes)
            ),
        ));
    } else {
        lines.push((Tone::Neutral, "No tokens counted this month".into()));
    }
    if let Some(cost) = month.cost {
        lines.push((Tone::Info, format!("Estimated this month · ${cost:.2}")));
    }
    if month.partial {
        lines.push((Tone::Warning, "Missing prices · add rates for all models".into()));
    }
    if month.uncounted > 0 {
        lines.push((Tone::Warning, format!("Uncounted turns · {}", month.uncounted)));
    }
}

fn notes(a: &SubscriptionAccount, now: i64) -> Vec<(Tone, String)> {
    let mut lines = Vec::new();
    if let Some(err) = &a.api_error {
        lines.push((Tone::Danger, err.clone()));
    }
    if let Some(date) = a.plan_settings.as_ref().filter(|v| v["kind"] == "renewal").or(a.billing.as_ref()) {
        let label =
            date["title"].as_str().unwrap_or(if date["estimated"] == true { "Estimated renewal" } else { "Renews" });
        if let Some(when) = date["date"].as_str() {
            let mut text = format!("{label} · {}", calendar_date(when, now));
            if let Some(note) = date["note"].as_str().filter(|note| !note.is_empty()) {
                text.push_str(&format!(" · {note}"));
            }
            lines.push((Tone::Info, text));
        }
    }
    if let Some(month) = api_month(a) {
        monthly_lines(month, &mut lines);
    }
    if let Some(spent) = a.spent {
        let limit = a.plan_settings.as_ref().and_then(|v| v["usd"].as_f64());
        lines.push((
            if limit.is_some_and(|usd| spent * 5.0 >= usd * 4.0) { Tone::Warning } else { Tone::Neutral },
            limit.map_or_else(
                || format!("Estimated spend · ${spent:.2}"),
                |usd| format!("Estimated spend · ${spent:.2} of ${usd:.2}"),
            ),
        ));
    }
    if let Some(fast) = &a.codex_fast_until {
        lines.push((Tone::Info, format!("Fast mode through {}", calendar_date(fast, now))));
    }
    if let Some(pace) = &a.pace {
        let verdict = if pace["gated"] == true { "Held back" } else { "On pace" };
        lines.push((
            Tone::Neutral,
            format!(
                "{verdict} · {:.0}% projected in 1h · {} pending",
                pace["fiveHourProjected"].as_f64().unwrap_or_default(),
                pace["pending"]
            ),
        ));
    }
    if a.status == "signed_out" {
        return lines;
    }
    if let Some(u) = &a.usage {
        if let Some(note) = usage_note(a) {
            lines.push((Tone::Warning, note));
        } else if u.cached {
            lines.push((Tone::Warning, "Cached usage from the CLI".into()));
        } else if readings(a).next().is_some() && !fresh(a, now) {
            lines.push((Tone::Warning, "Stale reading · refresh usage".into()));
        }
        if let Some(resets) = u.resets.as_ref().filter(|r| r.available > 0) {
            lines.push((Tone::Info, resets_line(resets)));
        }
        if u.check_resets_in_claude {
            lines.push((Tone::Neutral, "Check available resets in Claude".into()));
        }
        if let Some(n) = u.fable_resets {
            lines.push((Tone::Neutral, format!("Fable resets · {n}")));
        }
        if let Some(credits) = &u.credits {
            let text = if credits.unlimited {
                "Unlimited credits".into()
            } else {
                credits.balance.map_or_else(|| "Credits available".into(), |n| format!("{n} credits left"))
            };
            lines.push((Tone::Info, text));
        }
        if let Some(n) = u.agy_credits {
            lines.push((
                Tone::Info,
                format!("{n} AI credits left{}", if u.agy_credits_cached { " (cached)" } else { "" }),
            ));
        }
        if let Some(extra) = u.extra_usage.as_ref().filter(|e| e.enabled) {
            let code = extra.currency.as_deref().unwrap_or_default();
            let scale = if matches!(code, "JPY" | "KRW") { 1.0 } else { 100.0 };
            let mut text = "Extra usage on".to_owned();
            if let Some(spend) = extra.spend {
                text.push_str(&format!(" · {:.2} {code} spent", spend / scale));
            }
            if let Some(limit) = extra.limit {
                text.push_str(&format!(" of {:.2} {code}", limit / scale));
            }
            lines.push((Tone::Neutral, text));
        }
    }
    lines
}

fn next_actions(a: &SubscriptionAccount, now: i64, plan: &mut Vec<(i64, String)>) {
    let renewal = a.plan_settings.as_ref().filter(|v| v["kind"] == "renewal").or(a.billing.as_ref());
    if let Some(event) = renewal
        && let Some(date) = event["date"].as_str()
        && let Some(at) = timestamp(&format!("{date}T00:00:00Z"))
        && at + 86400 > now
    {
        let title = event["title"].as_str().unwrap_or(if event["estimated"] == true {
            "Review estimated renewal"
        } else {
            "Review renewal"
        });
        plan.push((at, format!("{} · {title} on {}", a.label, calendar_date(date, now))));
    }
    if let Some(at) = a
        .usage
        .as_ref()
        .and_then(|u| u.resets.as_ref())
        .filter(|r| r.available > 0)
        .and_then(|r| r.expires_at.as_deref())
        .and_then(timestamp)
        && at > now
        && at - now <= 7 * 86400
    {
        plan.push((at, format!("{} · Banked reset expires in {}", a.label, format_minutes((at - now + 59) / 60))));
    }
    if let Some(spent) = a.spent
        && let Some(limit) = a.plan_settings.as_ref().and_then(|v| v["usd"].as_f64())
        && spent * 5.0 >= limit * 4.0
    {
        plan.push((now, format!("{} · Review API spend · ${spent:.2} of ${limit:.2}", a.label)));
    }
    if status(a) != "ready" || !a.usage.as_ref().is_some_and(|u| !u.cached && u.error.is_none()) {
        return;
    }
    for w in readings(a) {
        let left = a.ceiling(w) - w.used_percent;
        if let Some(at) = w.resets_at.as_deref().and_then(timestamp)
            && at > now
            && at - now <= 86400
            && left > 20.0
        {
            plan.push((
                at,
                format!("{} · {} · {left:.0}% left for {}", a.label, w.label, format_minutes((at - now + 59) / 60)),
            ));
        }
    }
}

impl Dashboard {
    pub(crate) fn use_card_order(&mut self) {
        self.display.sort = Sort::Custom;
    }
    fn row(&mut self, height: f32, gap: f32, content: Content) {
        let top = self.rows.last().map_or(0.0, |r| r.top + r.height);
        self.rows.push(Row { top, height: height + gap, gap, content });
    }

    fn prepare(
        &mut self,
        subs: &SubscriptionsStateView,
        revision: u64,
        columns: usize,
        order: &Value,
        now: i64,
    ) -> bool {
        let now = now.div_euclid(60) * 60;
        let order_hash = if self.display.sort == Sort::Custom { hash_order(order) } else { 0 };
        let key = (
            revision,
            self.display.clone(),
            columns,
            crate::theme::ui_px(100.0).to_bits(),
            now / 60,
            order_hash,
        );
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.key = Some(key);
        self.rows.clear();
        self.ready = 0;
        self.total = 0;
        self.plan.clear();
        let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
        for (index, a) in subs.accounts.iter().enumerate() {
            if subs.hide_cli_logins && a.kind == "main" && a.paused() {
                continue;
            }
            self.total += 1;
            self.ready += usize::from(status(a) == "ready");
            next_actions(a, now, &mut self.plan);
            if !self.display.filter.is_empty() && status(a) != self.display.filter {
                continue;
            }
            if let Some((_, indices)) = groups.iter_mut().find(|(family, _)| *family == a.family) {
                indices.push(index);
            } else {
                groups.push((&a.family, vec![index]));
            }
        }
        self.plan.sort_by_key(|(at, _)| *at);
        for (family, mut indices) in groups {
            let accounts = &subs.accounts;
            let sort = self.display.sort;
            indices.sort_by_key(|&i| accounts[i].priority.unwrap_or(10));
            if sort == Sort::Custom {
                let ranks: std::collections::HashMap<_, _> = order[family]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, v)| (v.as_str().unwrap_or_default(), i))
                    .collect();
                indices.sort_by_key(|&i| ranks.get(accounts[i].id.as_str()).copied().unwrap_or(usize::MAX));
            } else if sort != Sort::Priority {
                indices.sort_by_cached_key(|&i| {
                    metric(&accounts[i], sort, now)
                        .map_or(i64::MAX, |m| (m * if sort == Sort::Reset { 1.0 } else { -1000.0 }) as i64)
                });
            }
            let mut weekly = 0.0;
            let mut count = 0;
            let next_id = subs.next_account.get(family).or_else(|| subs.paced_next.get(family));
            let mut next = String::new();
            let mut one_time = None;
            for &i in &indices {
                let a = &accounts[i];
                if a.next_agent_until.is_some() {
                    one_time = Some(a.label.clone());
                } else if next_id.map_or(a.is_default, |id| id == &a.id) {
                    next = a.label.clone();
                }
                if status(a) == "ready"
                    && fresh(a, now)
                    && let Some(w) = readings(a).find(|w| w.rank() == 1 || w.minutes == Some(10080.0))
                {
                    weekly += w.used_percent;
                    count += 1;
                }
            }
            let is_folded = self.display.folded.iter().any(|f| f == family);
            self.row(
                ui_row(47.0),
                if is_folded { GROUP_GAP } else { 12.0 },
                Content::Provider {
                    family: family.into(),
                    count: indices.len(),
                    average: (count > 0).then(|| weekly / count as f64),
                    next: one_time.unwrap_or(next),
                },
            );
            if is_folded {
                continue;
            }
            let table = self.display.table;
            for chunk in indices.chunks(if table { 1 } else { columns }) {
                let height = chunk
                    .iter()
                    .map(|&i| {
                        let a = &accounts[i];
                        if table {
                            ui_row(if columns > 1 { 54.0 } else { 80.0 })
                        } else {
                            ui_row(130.0)
                                + ui_row(38.0) * readings(a).count() as f32
                                + ui_row(19.0) * notes(a, now).len() as f32
                        }
                    })
                    .fold(0.0, f32::max);
                self.row(height, if table { 6.0 } else { 12.0 }, Content::Cards(chunk.to_vec()));
            }
            if let Some(last) = self.rows.last_mut() {
                last.height += GROUP_GAP - last.gap;
                last.gap = GROUP_GAP;
            }
        }
        true
    }

    fn visible(&self, top: f32, bottom: f32) -> &[Row] {
        let start = self.rows.partition_point(|r| r.top + r.height <= top);
        let end = self.rows.partition_point(|r| r.top < bottom);
        &self.rows[start..end.max(start)]
    }
}

fn line(ui: &mut Ui, p: &Palette, text: &str, color: Color32, size: f32, bold: bool) {
    let font = ui_font(if bold { Weight::SemiBold } else { Weight::Regular }, size);
    let label = egui::Label::new(RichText::new(text).font(font).color(color)).truncate();
    let response = ui.add(label);
    if response.rect.width() >= ui.max_rect().width() - 2.0 {
        tooltip(response, p, text, None);
    }
}

/// A [`line`] in a row of `height`.
fn note_line(ui: &mut Ui, p: &Palette, height: f32, text: &str, color: Color32, size: f32) {
    let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let layout = Layout::left_to_right(Align::Center);
    line(&mut ui.new_child(egui::UiBuilder::new().max_rect(area).layout(layout)), p, text, color, size, false);
}

fn meter(ui: &mut Ui, p: &Palette, a: &SubscriptionAccount, w: &UsageWindow, now: i64) {
    let (area, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(38.0)), Sense::hover());
    let reset = w.resets_at.as_deref().and_then(time_until);
    let elapsed = window_elapsed_fraction(w, now);
    let max = a.ceiling(w);
    let used = w.used_percent;
    let remaining = (max - used).max(0.0);
    let fill = if a.paused() {
        p.foreground_extra_muted
    } else {
        usage_tone(used).map_or(p.meter(), |tone| tone.fill(p))
    };
    let cy = area.top() + ui_row(11.0);
    let reserved = if max < 100.0 { ui_row(112.0) } else { ui_row(48.0) };
    let label = format!("{}{}", w.label, reset.map_or_else(String::new, |s| format!(" · resets in {s}")));
    paint_truncated_text(
        ui.painter(),
        area.left(),
        cy,
        (area.width() - reserved).max(0.0),
        &label,
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    if max < 100.0 {
        paint_cached_text(
            ui.painter(),
            Pos2::new(area.right() - ui_row(48.0), cy),
            Align2::RIGHT_CENTER,
            format!("Max {max:.0}%"),
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
    }
    paint_cached_text(
        ui.painter(),
        Pos2::new(area.right(), cy),
        Align2::RIGHT_CENTER,
        format!("{used:.0}%"),
        ui_font(Weight::SemiBold, 13.0),
        p.status_text(fill, p.surface1),
    );
    let bar = Rect::from_min_size(area.min + Vec2::new(0.0, ui_row(24.0)), Vec2::new(area.width(), ui_row(6.0)));
    paint_meter(ui, p, bar, (used / 100.0) as f32, fill);
    let mut tip = format!("{label} · {used:.0}% used · {remaining:.0}% left");
    if let Some(frac) = elapsed {
        let x = (bar.left() + frac * bar.width()).round();
        ui.painter().rect_filled(
            Rect::from_center_size(Pos2::new(x, bar.center().y), Vec2::new(2.0, bar.height())),
            0,
            p.surface1,
        );
        let percent = (frac * 100.0).round();
        let verdict = if used > percent as f64 + 5.0 {
            "ahead of pace"
        } else if used + 5.0 < percent as f64 {
            "room to spare"
        } else {
            "on pace"
        };
        tip.push_str(&format!(" · {percent:.0}% elapsed · {verdict}"));
    }
    if max < 100.0 {
        paint_meter_mark(ui.painter(), p, bar, (max / 100.0) as f32);
    }
    if let Some(burn) = w.burn_per_hour {
        tip.push_str(&format!(" · {burn}% per hour"));
    }
    if let Some(at) = w.runs_out_at.as_deref().and_then(time_until) {
        tip.push_str(&format!(" · projected limit in {at}"));
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &tip));
    tooltip(response, p, &tip, None);
}

/// The height of the row below the line of a card.
const FOOTER: f32 = 44.0;
/// The room between the providers.
const GROUP_GAP: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Card,
    /// A row of the table, with the usage beside the name.
    Row,
    /// A row of the table, with the usage below the name.
    TallRow,
}

/// The state of an account, and with `all` also its plan and its place in the rotation.
fn badges(ui: &mut Ui, p: &Palette, a: &SubscriptionAccount, all: bool, isolated_browser_profiles: bool) {
    if a.is_default {
        badge(ui, p, Tone::Accent, "Default");
    }
    if a.next_agent_until.is_some() {
        badge(ui, p, Tone::Info, "Next agent");
    }
    let state = match status(a) {
        "disabled" => Some((Tone::Neutral, "Disabled")),
        "limited" if a.ceiling_hit => Some((Tone::Danger, "Quota maximum")),
        "limited" => Some((Tone::Danger, "Limit reached")),
        "signed_out" => Some((Tone::Danger, "Signed out")),
        "checking" => Some((Tone::Warning, "Checking")),
        _ => None,
    };
    if let Some((tone, text)) = state {
        badge(ui, p, tone, text);
    }
    if !all {
        return;
    }
    if a.is_api() {
        let kind = if a.bedrock.is_some() {
            "Bedrock API"
        } else if a.vertex.is_some() {
            "Vertex AI"
        } else if a.azure.is_some() {
            "Azure API"
        } else {
            "API key"
        };
        badge(ui, p, Tone::Info, kind);
    } else if let Some(plan) = a.plan_name() {
        badge(ui, p, Tone::Neutral, &plan);
    }
    if isolated_browser_profiles && a.browser_profile.as_ref().is_some_and(|bp| bp.enabled) {
        badge(ui, p, Tone::Info, "Browser profile");
    }
    if let Some(rank) = a.priority {
        let mut text = format!("Priority {rank}");
        if let Some(weight) = a.weight.filter(|&n| n > 1) {
            text.push_str(&format!(" · Weight {weight}×"));
        }
        badge(ui, p, Tone::Neutral, &text);
    }
}

/// The usage in words, without the state that a badge shows.
fn usage_line(ui: &mut Ui, p: &Palette, a: &SubscriptionAccount) {
    if matches!(status(a), "disabled" | "signed_out") {
        return;
    }
    let text = crate::ui::composer::account_detail(a);
    let usage = ["Limit reached · ", "Quota maximum reached · "].iter().find_map(|state| text.strip_prefix(state));
    line(ui, p, usage.unwrap_or(&text), p.foreground_muted, 12.0, false);
}

fn card(
    ui: &mut Ui,
    p: &Palette,
    a: &SubscriptionAccount,
    look: Look,
    now: i64,
    isolated_browser_profiles: bool,
) -> Option<AccountAction> {
    let rect = ui.max_rect();
    ui.set_clip_rect(ui.clip_rect().intersect(rect));
    let radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    };
    let fill = if let Some(g) = p.glass {
        Color32::from_rgba_unmultiplied(p.surface1.r(), p.surface1.g(), p.surface1.b(), g.card_alpha)
    } else {
        p.surface1
    };
    ui.painter().rect(
        rect,
        radius,
        fill,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    if let Some(g) = p.glass {
        crate::ui::glass::paint_glass_overlay_chrome(ui.painter(), rect, f32::from(radius), g, 0.78);
    }
    let inside = rect.shrink2(Vec2::new(12.0, if look == Look::Card { 12.0 } else { ui_row(10.0) }));
    let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inside).layout(Layout::top_down(Align::Min)));
    let ui = &mut body;
    ui.spacing_mut().item_spacing = Vec2::new(5.0, 0.0);
    let mut action = None;
    let status = status(a);
    let name_color = if a.paused() { p.foreground_muted } else { p.foreground };
    let mut actions = account_actions(a);
    let tight = inside.width() < ui_row(326.0);
    ui.horizontal(|ui| {
        let (avatar, indicator) = ui.allocate_exact_size(Vec2::splat(ui_row(34.0)), Sense::hover());
        indicator.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{} · {}", a.label, status.replace('_', " ")))
        });
        let avatar_radius = if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            6
        };
        ui.painter().rect_filled(avatar, avatar_radius, crate::ui::widgets::neutral_fill(p));
        let initial = a.label.chars().next().unwrap_or('?').to_uppercase().to_string();
        paint_cached_text(
            ui.painter(),
            avatar.center(),
            Align2::CENTER_CENTER,
            initial,
            ui_font(Weight::SemiBold, 15.0),
            name_color,
        );
        let dot = match status {
            "ready" => p.dot_success,
            "limited" | "signed_out" => p.dot_danger,
            _ => p.foreground_muted,
        };
        ui.painter().circle(avatar.right_bottom() - Vec2::splat(2.0), 4.5, dot, Stroke::new(2.0, p.surface1));
        ui.add_space(5.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(task) = account_menu(ui, p, a, tight, isolated_browser_profiles) {
                action = Some(task);
            }
            if !tight
                && isolated_browser_profiles
                && a.browser_profile.as_ref().is_some_and(|bp| bp.enabled)
                && IconButton::new(
                    Icon::ExternalLink,
                    &format!("Open browser profile · {}", a.label),
                )
                .small()
                .show(ui, p)
                .clicked()
            {
                action = Some(AccountAction::OpenBrowserProfile);
            }
            if !tight
                && !a.is_api()
                && a.status != "signed_out"
                && IconButton::new(Icon::RefreshCw, &format!("Refresh usage for {}", a.label))
                    .small()
                    .show(ui, p)
                    .clicked()
            {
                action = Some(AccountAction::Refresh);
            }
            if a.family != "pi" || a.paused() {
                let mut on = !a.paused();
                if toggle_switch(ui, p, &mut on, &format!("Enable {}", a.label)) {
                    action = Some(AccountAction::SetEnabled(on));
                }
            }
            if !tight {
                for (text, task) in &actions {
                    let icon = match task {
                        AccountAction::SetDefault => Icon::Star,
                        AccountAction::SetNext(true) => Icon::SquarePlus,
                        AccountAction::SetNext(false) => Icon::SquareMinus,
                        AccountAction::ClearLimit => Icon::CircleCheck,
                        _ => continue,
                    };
                    if IconButton::new(icon, &format!("{text} · {}", a.label)).small().show(ui, p).clicked() {
                        action = Some(*task);
                    }
                }
            }
            if look == Look::Row {
                // One left edge for all rows, whatever buttons they have.
                let start = inside.left() + (inside.width() * 0.34).floor();
                let room = (ui.available_rect_before_wrap().right() - start).max(0.0);
                let size = Vec2::new(room, avatar.height());
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(size.x);
                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                    badges(ui, p, a, false, isolated_browser_profiles);
                    usage_line(ui, p, a);
                });
                ui.add_space(8.0);
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                line(ui, p, &a.label, name_color, 14.0, true);
                let mut info: Vec<&str> = [a.email.as_deref(), a.organization.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty() && *s != a.label)
                    .collect();
                if let Some(host) = a.azure.as_ref().and_then(|v| v["host"].as_str()) {
                    info.push(host);
                }
                if let Some(region) = a.bedrock.as_ref().and_then(|v| v["region"].as_str()) {
                    info.push(region);
                }
                if let Some(project) = a.vertex.as_ref().and_then(|v| v["project"].as_str()) {
                    info.push(project);
                }
                if let Some(api) = &a.api {
                    let url = api["baseUrl"].as_str().map(|url| url.trim_start_matches("https://"));
                    info.push(url.unwrap_or(if a.family == "codex" {
                        "OpenAI API"
                    } else {
                        "Anthropic API"
                    }));
                }
                if info.is_empty() {
                    info.push(if a.kind == "main" {
                        "CLI login"
                    } else if a.is_api() {
                        "Billed per use"
                    } else {
                        "Subscription"
                    });
                }
                line(ui, p, &info.join(" · "), p.foreground_muted, 12.0, false);
            });
        });
    });
    if look == Look::Row {
        return action;
    }
    ui.add_space(7.0);
    ui.horizontal(|ui| {
        // The meters of two cards beside each other start at one height, with badges or without.
        ui.set_min_height(ui_row(18.0));
        badges(ui, p, a, look == Look::Card, isolated_browser_profiles);
        if look == Look::TallRow {
            usage_line(ui, p, a);
        }
    });
    if look == Look::TallRow {
        return action;
    }
    ui.add_space(7.0);
    let mut windows: Vec<_> = readings(a).collect();
    windows.sort_by_key(|w| w.rank());
    for window in windows {
        meter(ui, p, a, window, now);
    }
    for (tone, note) in notes(a, now.div_euclid(60) * 60) {
        note_line(ui, p, ui_row(19.0), &note, p.status_text(tone.color(p), p.surface1), 12.0);
    }
    // The row lies in the middle between its line and the edge of the card.
    let footer = rect.with_min_y(rect.bottom() - ui_row(FOOTER)).shrink2(Vec2::new(12.0, 0.0));
    ui.painter().hline(footer.x_range(), footer.top(), Stroke::new(1.0, p.border));
    let centered = Layout::left_to_right(Align::Center);
    let mut footer_ui = ui.new_child(egui::UiBuilder::new().max_rect(footer).layout(centered));
    let ui = &mut footer_ui;
    let updated = a.usage.as_ref().and_then(|u| timestamp(&u.fetched_at)).map(|t| relative_time(t, now));
    let mut text = if a.agent_count == 0 { "Idle".into() } else { plural(a.agent_count as usize, "agent") };
    if let Some(left) = a.limited_until.as_deref().and_then(time_until) {
        text.push_str(&format!(" · limited for {left}"));
    } else if let Some(age) = updated {
        text.push_str(&format!(" · updated {age}{}", if age == "now" { "" } else { " ago" }));
    }
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if IconButton::new(Icon::Info, &format!("Details for {}", a.label)).small().show(ui, p).clicked() {
            action = Some(AccountAction::Ask(AccountTask::Edit(Editor::Details)));
        }
        if a.paused() {
            actions = vec![("Enable", AccountAction::SetEnabled(true))];
        }
        if let Some((label, task)) =
            actions.iter().find(|(_, t)| matches!(t, AccountAction::Ask(_) | AccountAction::SetEnabled(true)))
        {
            let label = if *label == "Use a banked reset" { "Use reset" } else { label };
            if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                action = Some(*task);
            }
        }
        ui.with_layout(centered, |ui| line(ui, p, &text, p.foreground_muted, 12.0, false));
    });
    action
}

fn display_menu(ui: &mut Ui, p: &Palette, d: &mut Display, hide: bool) -> bool {
    let mut toggle = false;
    let button = IconButton::new(Icon::ListFilter, "Account display")
        .active(!d.filter.is_empty() || d.table || d.sort != Sort::Priority)
        .show(ui, p);
    egui::Popup::menu(&button).gap(4.0).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        ui.set_width(ui_row(200.0));
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_caption(ui, p, "Layout");
        for (table, icon, label) in [(false, Icon::LayoutGrid, "Cards"), (true, Icon::Rows2, "Table")] {
            let row = MenuRow { icon: Some(icon), label, selected: d.table == table, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                d.table = table;
            }
        }
        menu_separator(ui, p);
        menu_caption(ui, p, "Show");
        for (value, label) in [
            ("", "All accounts"),
            ("ready", "Ready"),
            ("limited", "Limit reached"),
            ("disabled", "Disabled"),
            ("signed_out", "Signed out"),
        ] {
            if menu_row(ui, p, MenuRow { label, selected: d.filter == value, ..Default::default() }).clicked() {
                d.filter = value;
            }
        }
        menu_separator(ui, p);
        menu_caption(ui, p, "Sort by");
        for (sort, label) in [
            (Sort::Priority, "Priority"),
            (Sort::Custom, "Card order"),
            (Sort::Room, "Most remaining"),
            (Sort::Reset, "Soonest reset"),
            (Sort::Cost, "Highest cost"),
        ] {
            if menu_row(ui, p, MenuRow { label, selected: d.sort == sort, ..Default::default() }).clicked() {
                d.sort = sort;
            }
        }
        menu_separator(ui, p);
        toggle = menu_row(ui, p, MenuRow { label: "Hide CLI logins", selected: hide, ..Default::default() }).clicked();
    });
    toggle
}

pub fn show_subscriptions_screen(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    if !state.plugins_listed || !state.has_plugin("subscriptions") {
        page(ui, "paseo_subscriptions_screen", PAGE_WIDTH, |ui| {
            page_header(ui, &p, "Subscriptions", "", |_| {});
            if !show_unconnected(ui, state, &p) {
                let (title, detail) = if state.plugins_listed {
                    ("Subscriptions unavailable", "Install and enable the Subscriptions plugin on the connected daemon.")
                } else {
                    ("Loading subscriptions", "Waiting for the daemon’s plugin list.")
                };
                empty_state(ui, &p, Icon::Gauge, title, detail, None);
            }
        });
        return;
    }
    let connected = matches!(state.connection, crate::state::ConnectionState::Connected(_));
    let subs = &state.subscriptions;
    let refreshing = state.subscriptions_refreshing;
    let dash = &mut state.account_changes.dashboard;
    let mut action = None;
    let mut refresh = None;
    let mut open = None;
    let mut fold = None;
    let mut to_connection = false;
    let mut read_order = false;
    let now = jiff::Timestamp::now().as_second();
    crate::pane::changes_in(60 - now.rem_euclid(60));
    page(ui, "paseo_subscriptions_screen", PAGE_WIDTH, |ui| {
        let wide = ui.available_width() >= ui_row(700.0);
        let columns = if wide { 2 } else { 1 };
        dash.prepare(subs, state.subscriptions_revision, columns, &state.account_changes.order, now);
        let mode = match (subs.auto_switch, subs.auto_continue) {
            (true, true) => "Auto-switch and resume",
            (true, false) => "Auto-switch on",
            _ => "Auto-switch off",
        };
        let subtitle = format!("{} of {} ready · {mode}", dash.ready, dash.total);
        let controls = |ui: &mut Ui| {
            ui.add_enabled_ui(connected, |ui| {
                if let Some(family) = add_button(ui, &p) {
                    open = Some((Editor::Add, family.to_owned()));
                }
            });
            ui.add_enabled_ui(connected && !refreshing, |ui| {
                if refreshing {
                    busy_button(TextButton::new(ButtonKind::Secondary, "Refreshing"), true).show(ui, &p);
                } else if IconButton::new(Icon::RefreshCw, "Refresh usage").show(ui, &p).clicked() {
                    refresh = Some(json!({}));
                }
            });
            for (icon, editor) in [
                (Icon::SlidersHorizontal, Editor::Preferences),
                (Icon::Database, Editor::Backups),
                (Icon::Activity, Editor::Activity),
            ] {
                if IconButton::new(icon, editor.title()).show(ui, &p).clicked() {
                    open = Some((editor, String::new()));
                }
            }
            if display_menu(ui, &p, &mut dash.display, subs.hide_cli_logins) {
                open = Some((Editor::HideCli, String::new()));
            }
            if IconButton::new(Icon::CalendarDays, "Planning").active(dash.planning).show(ui, &p).clicked() {
                dash.planning = !dash.planning;
            }
        };
        if wide {
            page_header(ui, &p, "Subscriptions", &subtitle, controls);
        } else {
            page_header(ui, &p, "Subscriptions", &subtitle, |_| {});
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(6.0);
                controls(ui);
            });
            ui.add_space(8.0);
        }
        if connected && !dash.order_requested && !subs.accounts.is_empty() {
            dash.order_requested = true;
            read_order = true;
        }
        if dash.planning {
            crate::ui::widgets::card(ui, &p, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let title = "Upcoming resets, renewals and spending";
                ui.label(RichText::new(title).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
                if dash.plan.is_empty() {
                    ui.label(muted(&p, "Nothing in the coming days"));
                    return;
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                let h = ui_row(22.0);
                egui::ScrollArea::vertical().id_salt("upcoming").max_height(h * 8.0).show_rows(
                    ui,
                    h,
                    dash.plan.len(),
                    |ui, range| {
                        for (_, text) in &dash.plan[range] {
                            note_line(ui, &p, h, text, p.foreground_muted, 13.0);
                        }
                    },
                );
            });
            ui.add_space(12.0);
        }
        for warning in &subs.warnings {
            notice(ui, &p, Icon::TriangleAlert, Tone::Warning, warning);
            ui.add_space(8.0);
        }
        if dash.rows.is_empty() {
            if let Some(clicked) = unconnected_note(ui, &p, &state.connection) {
                to_connection = clicked;
                return;
            }
            if dash.display.filter.is_empty() {
                empty_state(ui, &p, Icon::Gauge, "No accounts", "Choose Add account to sign in to a provider.", None);
            } else {
                let clear = TextButton::new(ButtonKind::Secondary, "Show all accounts");
                if empty_state(
                    ui,
                    &p,
                    Icon::ListFilter,
                    "No matching accounts",
                    "No accounts match the active filter.",
                    Some(clear),
                ) {
                    dash.display.filter = "";
                    ui.ctx().request_repaint();
                }
            }
            return;
        }
        let table = dash.display.table;
        let look = match (table, wide) {
            (false, _) => Look::Card,
            (true, true) => Look::Row,
            (true, false) => Look::TallRow,
        };
        let columns = if table { 1 } else { columns };
        let origin = ui.cursor().min;
        let width = ui.available_width();
        let last = dash.rows.last().unwrap();
        ui.allocate_space(Vec2::new(width, last.top + last.height));
        for row in dash.visible(ui.clip_rect().top() - origin.y, ui.clip_rect().bottom() - origin.y) {
            let start = origin + Vec2::new(0.0, row.top);
            match &row.content {
                Content::Provider { family, count, average, next } => {
                    let rect = Rect::from_min_size(start, Vec2::new(width, row.height));
                    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(family).max_rect(rect));
                    let ui = &mut child;
                    let name = provider_label(family);
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, ui_row(CONTROL_HEIGHT)),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            for (icon, editor) in [
                                (Icon::Plus, Editor::Add),
                                (Icon::Route, Editor::Preview),
                                (Icon::Settings, Editor::Family),
                            ] {
                                let enabled = connected || editor != Editor::Add;
                                ui.add_enabled_ui(enabled, |ui| {
                                    if IconButton::new(icon, &format!("{} · {name}", editor.title()))
                                        .show(ui, &p)
                                        .clicked()
                                    {
                                        open = Some((editor, family.clone()));
                                    }
                                });
                            }
                            ui.add_enabled_ui(connected && !refreshing, |ui| {
                                if IconButton::new(Icon::RefreshCw, &format!("Refresh usage of {name}"))
                                    .show(ui, &p)
                                    .clicked()
                                {
                                    refresh = Some(json!({"family":family}));
                                }
                            });
                            let left_room = ui.available_width().max(0.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(left_room, ui_row(CONTROL_HEIGHT)),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    let folded = dash.display.folded.contains(family);
                                    let (fold_icon, verb) = if folded {
                                        (Icon::ChevronRight, "Expand")
                                    } else {
                                        (Icon::ChevronDown, "Collapse")
                                    };
                                    if IconButton::new(fold_icon, &format!("{verb} {name}"))
                                        .small()
                                        .show(ui, &p)
                                        .clicked()
                                    {
                                        fold = Some(family.clone());
                                    }
                                    let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                                    paint_provider(ui, &p, family, r.center(), 18.0);
                                    let title = if family == "codex" && wide {
                                        "ChatGPT (Codex)".into()
                                    } else {
                                        name.clone()
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(title)
                                                .font(ui_font(Weight::SemiBold, 15.0))
                                                .color(p.foreground),
                                        )
                                        .truncate(),
                                    );
                                    ui.label(muted(&p, count.to_string()));
                                    if wide && let Some(avg) = average {
                                        ui.add_space(6.0);
                                        let tone = crate::ui::composer::usage_tone(*avg).unwrap_or(Tone::Neutral);
                                        badge(ui, &p, tone, &format!("Weekly average · {avg:.0}% used"));
                                    }
                                },
                            );
                        },
                    );
                    if !next.is_empty() {
                        line(
                            ui,
                            &p,
                            &format!("Next agent · {next} · {}", strategy(subs)),
                            p.foreground_muted,
                            13.0,
                            false,
                        );
                    }
                }
                Content::Cards(indices) => {
                    let w = ((width - 12.0 * (columns - 1) as f32) / columns as f32).floor();
                    for (i, index) in indices.iter().enumerate() {
                        let a = &subs.accounts[*index];
                        let rect = Rect::from_min_size(
                            start + Vec2::new(i as f32 * (w + 12.0), 0.0),
                            Vec2::new(w, row.height - row.gap),
                        );
                        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(&a.id).max_rect(rect));
                        if let Some(task) = card(&mut child, &p, a, look, now, subs.isolated_browser_profiles) {
                            action = Some((a.id.clone(), task));
                        }
                    }
                }
            }
        }
    });
    if let Some(family) = fold {
        if dash.display.folded.contains(&family) {
            dash.display.folded.retain(|f| f != &family);
        } else {
            dash.display.folded.push(family);
        }
        ui.ctx().request_repaint();
    }
    if to_connection {
        open_connection_settings(state);
    }
    if read_order {
        state.ask_accounts("settings.tile-order.read", json!({}));
    }
    if let Some(input) = refresh {
        state.refresh_usage_for(input);
    }
    if let Some((kind, family)) = open {
        if kind == Editor::Add {
            crate::ui::accounts::open_adding(state, family);
        } else {
            state.open_account_dialog(AccountTask::Edit(kind), family, None);
        }
        state.changes.everything();
    }
    if let Some((id, task)) = action {
        apply_account_action(state, id, &task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_rows_are_bounded_and_layout_tracks_its_inputs() {
        let mut view = SubscriptionsStateView::default();
        view.accounts = (0..1000)
            .map(|n| SubscriptionAccount {
                id: n.to_string(),
                family: "claude".into(),
                status: "ready".into(),
                ..Default::default()
            })
            .collect();
        let mut dash = Dashboard::default();
        let order = Value::Null;
        assert!(dash.prepare(&view, 1, 2, &order, 0));
        assert!(!dash.prepare(&view, 1, 2, &order, 59));
        assert_eq!(dash.rows.len(), 501);
        assert!(dash.visible(5000.0, 5800.0).len() <= 7);
        assert!(dash.prepare(&view, 1, 1, &order, 59));
        assert_eq!(dash.rows.len(), 1001);
        assert!(dash.prepare(&view, 1, 1, &order, 60));
        dash.display.filter = "limited";
        assert!(dash.prepare(&view, 1, 1, &order, 60));
        assert!(dash.rows.is_empty());
        view.accounts[0].ceiling_hit = true;
        assert!(dash.prepare(&view, 2, 1, &order, 60));
        assert_eq!(dash.rows.len(), 2);
        dash.display.folded.push("claude".into());
        assert!(dash.prepare(&view, 2, 1, &order, 60));
        assert_eq!(dash.rows.len(), 1);
        dash.display.folded.clear();
        dash.display.filter = "";
        dash.display.sort = Sort::Custom;
        let first_order = json!({"claude": ["1", "0"]});
        let second_order = json!({"claude": ["0", "1"]});
        assert!(dash.prepare(&view, 2, 1, &first_order, 60));
        assert!(!dash.prepare(&view, 2, 1, &first_order, 60), "unchanged custom order must hit cache");
        assert!(dash.prepare(&view, 2, 1, &second_order, 60), "updated custom order must invalidate cache");
    }

    #[test]
    fn the_notes_of_a_card_end_above_its_footer() {
        let now = timestamp("2026-12-30T08:01:00Z").unwrap();
        let view: SubscriptionsStateView = serde_json::from_value(json!({"accounts":[{"id":"work","family":"claude",
            "label":"Work","status":"ready","apiError":"Refused","planSettings":{"kind":"renewal","date":"2027-01-14"},
            "usage":{"fetchedAt":"2026-12-30T08:00:00Z","credits":{"balance":12},
                "windows":[{"id":"a","label":"5-hour","usedPercent":45},{"id":"b","label":"Weekly","usedPercent":5}]}}]}))
        .unwrap();
        let mut dash = Dashboard::default();
        dash.prepare(&view, 1, 2, &Value::Null, now);
        let height = dash.rows[1].height - dash.rows[1].gap;
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let run = || {
            ctx.run_ui(Default::default(), |ui| {
                let rect = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(420.0, height));
                card(&mut ui.new_child(egui::UiBuilder::new().max_rect(rect)), &p, &view.accounts[0], Look::Card, now, false);
            })
        };
        run().drop_without_applying_deltas();
        let output = run();
        let bottom = |wanted: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains(wanted) => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            })
        };
        let footer = 10.0 + height - ui_row(FOOTER);
        let last = bottom("12 credits left").expect("the last note");
        assert!((4.0..12.0).contains(&(footer - last.bottom())), "{last:?} above {footer}");
        let age = bottom("updated").expect("the footer").center().y;
        assert!((age - (footer + ui_row(FOOTER) * 0.5)).abs() <= 1.0, "{age}");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_row_of_the_table_names_a_state_once() {
        let account = |fields: Value| {
            let mut account = json!({"id":"a","family":"claude","label":"Work","status":"ready","usage":{
                "windows":[{"id":"w","label":"Weekly","usedPercent":100}]}});
            account.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            serde_json::from_value::<SubscriptionAccount>(account).unwrap()
        };
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        for (fields, state, usage) in [
            (json!({"disabled":true}), "Disabled", ""),
            (json!({"status":"signed_out"}), "Signed out", ""),
            (json!({"status":"limited","limitedUntil":"2099-01-01T00:00:00Z"}), "Limit reached", "Weekly 0% left"),
            (json!({"ceilingHit":true}), "Quota maximum", "Weekly 0% left"),
        ] {
            let account = account(fields);
            for look in [Look::Row, Look::TallRow] {
                let output = ctx.run_ui(Default::default(), |ui| {
                    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 80.0));
                    card(&mut ui.new_child(egui::UiBuilder::new().max_rect(rect)), &p, &account, look, 0, false);
                });
                let texts: Vec<_> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
                output.drop_without_applying_deltas();
                assert_eq!(texts.iter().filter(|text| text.contains(state)).count(), 1, "{texts:?}");
                assert!(usage.is_empty() || texts.iter().any(|text| text == usage), "{texts:?}");
            }
        }
    }

    #[test]
    fn planning_is_chronological_and_uses_the_eighty_percent_budget_threshold() {
        let now = timestamp("2026-12-30T08:00:00Z").unwrap();
        let view=serde_json::from_value(json!({"accounts":[
            {"label":"Work","status":"ready","billing":{"date":"2027-01-01"},"usage":{"resets":{"available":1,"expiresAt":"2026-12-31T08:00:00Z"}}},
            {"label":"Paid","spent":2.4,"planSettings":{"kind":"budget","usd":3}},
            {"label":"Past","billing":{"date":"2026-12-01"}}
        ]})).unwrap();
        let mut dash = Dashboard::default();
        dash.prepare(&view, 1, 2, &Value::Null, now);
        assert_eq!(dash.plan.len(), 3);
        assert!(dash.plan[0].1.contains("Review API spend"));
        assert!(dash.plan[1].1.contains("Banked reset expires"));
        assert!(dash.plan[2].1.contains("Review renewal"));
    }

    #[test]
    fn api_cost_uses_the_input_rate_for_unpriced_writes_and_flags_missing_prices() {
        let a = SubscriptionAccount {
            azure: Some(json!({
                "prices":{"fast":{"input":2,"cachedInput":1,"output":5}},
                "usage":{"models":{"fast":{"input":3000000,"cachedInput":1000000,"cacheWrite":1000000,"output":1000000},"other":{"output":1}}}
            })),
            ..Default::default()
        };
        let month = api_month(&a).unwrap();
        assert_eq!(month.cost, Some(10.0));
        assert!(month.partial);
    }

    #[test]
    fn summary_uses_fresh_quota_and_ignores_old_signed_out_readings() {
        let mut a: SubscriptionAccount = serde_json::from_value(json!({
            "status":"ready","quotaCeilings":{"primary":75},
            "usage":{"fetchedAt":"2026-12-30T08:00:00Z","credits":{"balance":12},
                "windows":[{"id":"primary","label":"5-hour","usedPercent":45,"resetsAt":"2026-12-30T09:00:00Z"}]}
        }))
        .unwrap();
        let now = timestamp("2026-12-30T08:01:00Z").unwrap();
        assert_eq!(metric(&a, Sort::Room, now), Some(30.0));
        assert_eq!(metric(&a, Sort::Room, now + 1800), None);
        assert!(notes(&a, now).iter().any(|(_, line)| line.contains("12 credits")));
        a.status = "signed_out".into();
        assert_eq!(readings(&a).count(), 0);
        assert!(notes(&a, now).is_empty());
    }
}
