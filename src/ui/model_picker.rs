//! Shared provider, model, thinking-effort, benchmark hint, and preset helpers
//! used by both Agent Arena and Spydr.

use crate::arena::{ModelChoice, available};
use crate::benchmarks;
use crate::display::{model_name, provider_name};
use crate::icons::{BrandIcon, Icon};
use crate::plugins::SubscriptionsStateView;
use crate::protocol::{AgentModelDefinition, ProviderSnapshotEntry, ThinkingOption, thinking_label};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::composer::{Pill, fit_pills};
use crate::ui::new_workspace::provider_menu;
use crate::ui::widgets::{
    MenuRow, SelectStyle, Tone, badge, badge_width, cached_no_wrap_galley, menu_row,
    menu_separator, model_menu, model_menu_width, muted, select, text_tooltip, thinking_menu,
    thinking_menu_width,
};
use egui::{Align, Align2, Color32, Key, Layout, Pos2, RichText, Role, Ui, UiBuilder, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::hash::Hash;

/// Sets `choice.provider` to the `slot`-th available provider (falling back to the first)
/// when no provider has been chosen yet.
pub(crate) fn ensure_default_provider(
    choice: &mut ModelChoice,
    providers: &[ProviderSnapshotEntry],
    slot: usize,
) {
    if choice.provider.is_empty() {
        let mut usable = providers.iter().filter(|entry| available(entry));
        if let Some(first) = usable.clone().nth(slot).or_else(|| usable.next()) {
            choice.provider.clone_from(&first.provider);
        }
    }
}

/// Compact benchmark score label with a full provenance tooltip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BenchmarkHint {
    pub short: String,
    pub tooltip: String,
}

/// Builds a compact benchmark badge hint for a model from `store`.
/// Never fabricates `0` when scores are missing; prefers Terminal-Bench 4.1 for coding
/// agents and falls back to GDPval-AA 2.1.
pub(crate) fn benchmark_hint(
    store: &benchmarks::Benchmarks,
    provider: &str,
    model_id: &str,
    model_label: &str,
) -> Option<BenchmarkHint> {
    if provider.is_empty() || model_id.is_empty() {
        return None;
    }
    let [terminal, work] = store.candidates(provider, model_id, model_label, false);
    let short = match (terminal, work) {
        (Some(t), _) => format!("Terminal-Bench {:.0}%", t.score),
        (None, Some(w)) => format!("GDPval {:.0} Elo", w.score),
        (None, None) => return None,
    };
    let mut tooltip = store.picker_note(provider, model_id, model_label).unwrap_or_else(|| short.clone());
    if !model_label.is_empty() {
        tooltip = format!("{model_label}\n{tooltip}");
    }
    Some(BenchmarkHint { short, tooltip })
}

/// The score of a model. Its tooltip tells where the score comes from.
pub(crate) fn show_benchmark_badge(ui: &mut Ui, p: &Palette, hint: &BenchmarkHint) {
    let resp = badge(ui, p, Tone::Neutral, &hint.short);
    resp.widget_info(|| {
        WidgetInfo::labeled(Role::Label, true, format!("Benchmark {}", hint.short))
    });
    text_tooltip(resp, p, &hint.tooltip, ui_font(Weight::Regular, 12.0));
}

/// The name of a field that `label` draws, and at the right end of its line the score of the model.
fn field_head(
    ui: &mut Ui,
    p: &Palette,
    text: &str,
    hint: Option<&BenchmarkHint>,
    label: &dyn Fn(&mut Ui, &str),
) {
    let top = ui.cursor().top();
    label(ui, text);
    let Some(hint) = hint else { return };
    let name = cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Medium, 13.0), Color32::PLACEHOLDER);
    let size = Vec2::new(badge_width(ui, &hint.short), ui_row(18.0));
    if name.size().x + 8.0 + size.x > ui.available_width() {
        return;
    }
    // Beside the name instead of in a row with it, which would be taller than those without a badge.
    let end = Pos2::new(ui.max_rect().right(), (top + name.size().y * 0.5).round());
    let rect = Align2::RIGHT_CENTER.anchor_size(end, size);
    show_benchmark_badge(&mut ui.new_child(UiBuilder::new().max_rect(rect)), p, hint);
}

/// Resolved display metadata for a [`ModelChoice`].
pub(crate) struct ResolvedChoice<'a> {
    pub provider_label: String,
    pub provider_icon: Icon,
    pub provider_brand: Option<BrandIcon>,
    pub model_label: Cow<'a, str>,
    /// Brand icon for the selected model, omitted when it matches the provider mark.
    pub model_brand: Option<BrandIcon>,
    pub model_id: &'a str,
    pub models: &'a [AgentModelDefinition],
    pub thinking_options: &'a [ThinkingOption],
    pub thinking_text: String,
    pub benchmark: Option<BenchmarkHint>,
}

/// Resolves provider/model labels, icons, thinking options, and benchmark hints for `choice`.
pub(crate) fn resolve_choice<'a>(
    providers: &'a [ProviderSnapshotEntry],
    choice: &'a ModelChoice,
) -> ResolvedChoice<'a> {
    let has_provider = !choice.provider.is_empty();
    let provider_label = if has_provider {
        provider_name(providers, &choice.provider)
    } else {
        String::new()
    };
    let provider_brand = has_provider
        .then(|| BrandIcon::for_provider(&choice.provider))
        .flatten();
    let provider_icon = Icon::for_provider(&choice.provider);
    let entry = providers.iter().find(|entry| entry.provider == choice.provider);
    let models = entry.and_then(|entry| entry.models.as_deref()).unwrap_or_default();
    let selected_model = match choice.model.as_deref() {
        Some(id) => models.iter().find(|m| m.id == id),
        None => models.iter().find(|m| m.is_default == Some(true)),
    };
    let model_label: Cow<'a, str> = match choice.model.as_deref() {
        Some(id) => model_name(providers, &choice.provider, id),
        None => Cow::Borrowed("Provider default"),
    };
    let model_brand = has_provider
        .then(|| {
            choice
                .model
                .as_deref()
                .and_then(|id| BrandIcon::for_model(id, &model_label, &choice.provider))
                .or_else(|| {
                    selected_model
                        .and_then(|m| BrandIcon::for_model(&m.id, m.name(), &choice.provider))
                })
                .filter(|brand| Some(*brand) != provider_brand)
        })
        .flatten();
    let model_id = selected_model
        .map(|m| m.id.as_str())
        .or(choice.model.as_deref())
        .unwrap_or("");
    let thinking_options = selected_model
        .and_then(|m| m.thinking_options.as_deref())
        .unwrap_or(&[]);
    let thinking_text = match choice.thinking_option_id.as_deref() {
        Some(id) => thinking_options
            .iter()
            .find(|opt| opt.id == id)
            .map_or_else(|| thinking_label(id), |opt| opt.label.clone()),
        None => "Default".to_owned(),
    };
    let benchmark = if has_provider && !model_id.is_empty() {
        let store = benchmarks::current();
        let label = selected_model.map_or(model_label.as_ref(), AgentModelDefinition::name);
        benchmark_hint(&store, &choice.provider, model_id, label)
    } else {
        None
    };
    ResolvedChoice {
        provider_label,
        provider_icon,
        provider_brand,
        model_label,
        model_brand,
        model_id,
        models,
        thinking_options,
        thinking_text,
        benchmark,
    }
}

/// Formats a compact single-line summary for a [`ModelChoice`], omitting any part equal
/// to `omit_name` or `"Provider default"`, and appending the chosen thinking effort if any.
pub(crate) fn summary_line(
    providers: &[ProviderSnapshotEntry],
    choice: &ModelChoice,
    omit_name: &str,
) -> String {
    let resolved = resolve_choice(providers, choice);
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if !resolved.provider_label.is_empty() && resolved.provider_label != omit_name {
        parts.push(resolved.provider_label);
    }
    if choice.model.is_some() && resolved.model_label != omit_name {
        parts.push(resolved.model_label.into_owned());
    }
    if choice.thinking_option_id.is_some() && !resolved.thinking_text.is_empty() {
        parts.push(resolved.thinking_text);
    }
    parts.join(" · ")
}

fn accessible_combo_label(role_label: &str, kind: &str, value: &str) -> String {
    if role_label.is_empty() {
        format!("{kind}: {value}")
    } else {
        format!("{role_label} {kind}: {value}")
    }
}

fn provider_tooltip(choice: &ModelChoice, resolved: &ResolvedChoice<'_>) -> String {
    if choice.provider.is_empty() {
        "Choose provider".to_owned()
    } else {
        format!("Provider: {}", resolved.provider_label)
    }
}

fn model_tooltip(choice: &ModelChoice, resolved: &ResolvedChoice<'_>) -> String {
    if choice.provider.is_empty() {
        return "Choose a provider first".to_owned();
    }
    let default_name = resolved
        .models
        .iter()
        .find(|m| m.is_default == Some(true))
        .map(AgentModelDefinition::name);
    let mut tip = match (choice.model.as_deref(), default_name) {
        (None, Some(name)) => format!("Model: {name} · Provider default"),
        (None, None) => format!("Model: Provider default · {}", resolved.provider_label),
        (Some(_), _) => format!("Model: {} · {}", resolved.model_label, resolved.provider_label),
    };
    if let Some(hint) = &resolved.benchmark {
        tip.push('\n');
        tip.push_str(&hint.short);
    }
    tip
}

fn may_open_select_menu(ui: &Ui) -> bool {
    ui.input(|i| {
        i.pointer.primary_clicked()
            || i.pointer.primary_pressed()
            || i.key_pressed(Key::Enter)
            || i.key_pressed(Key::Space)
    })
}

/// Renders the shared thinking/effort popup contents (Default + model thinking options).
fn thinking_popup(
    ui: &mut Ui,
    p: &Palette,
    provider: &str,
    resolved: &ResolvedChoice<'_>,
    selected: Option<&str>,
) -> Option<Option<String>> {
    let mut picked = None;
    let default_row = MenuRow {
        icon: Some(Icon::Undo2),
        label: "Default",
        selected: selected.is_none(),
        ..Default::default()
    };
    if menu_row(ui, p, default_row).clicked() {
        picked = Some(None);
    }
    if !resolved.thinking_options.is_empty() {
        menu_separator(ui, p);
    }
    if let Some(option) = thinking_menu(
        ui,
        p,
        resolved.thinking_options,
        selected,
        provider,
        resolved.model_id,
    ) {
        picked = Some(Some(option));
    }
    picked
}

/// Applies provider/model/thinking changes, clearing stale dependent selections.
fn apply_picks(
    choice: &mut ModelChoice,
    provider: Option<String>,
    model: Option<Option<String>>,
    thinking: Option<Option<String>>,
) -> bool {
    let mut changed = false;
    if let Some(model) = model {
        choice.model = model;
        choice.thinking_option_id = None;
        changed = true;
    }
    if let Some(thinking) = thinking {
        choice.thinking_option_id = thinking;
        changed = true;
    }
    if let Some(provider) = provider.filter(|next| *next != choice.provider) {
        *choice = ModelChoice {
            provider,
            model: None,
            thinking_option_id: None,
        };
        changed = true;
    }
    changed
}

/// Framed two-column provider + model pickers (stacking vertically below 460px), plus an
/// optional thinking/effort row and benchmark score badge when available for the selected model.
/// Returns whether the user changed any selection.
pub(crate) fn show_fields(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    id: impl Hash + std::fmt::Debug,
    choice: &mut ModelChoice,
    role_label: &str,
    label: &dyn Fn(&mut Ui, &str),
) -> bool {
    let room = ui.available_width();
    let (layout, width) = if room < ui_row(460.0) {
        (Layout::top_down(Align::Min), room.max(0.0))
    } else {
        (Layout::left_to_right(Align::Min), ((room - 12.0) * 0.5).floor().max(0.0))
    };
    ui.push_id(id, |ui| {
        let resolved = resolve_choice(providers, choice);
        let provider_tip = provider_tooltip(choice, &resolved);
        let model_tip = model_tooltip(choice, &resolved);
        let may_open = may_open_select_menu(ui);
        let (mut picked_provider, mut picked_model, mut picked_thinking) = (None, None, None);
        ui.with_layout(layout, |ui| {
            let line_gap = ui.spacing().item_spacing.y;
            ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
            let provider_text = if choice.provider.is_empty() {
                "Choose provider"
            } else {
                &resolved.provider_label
            };
            let provider_style = SelectStyle {
                icon: (!choice.provider.is_empty() && resolved.provider_brand.is_none())
                    .then_some(resolved.provider_icon),
                brand: resolved.provider_brand,
                tooltip: &provider_tip,
                width: Some(width),
                menu_width: ui_row(260.0),
                ..Default::default()
            };
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = line_gap;
                label(ui, "Provider");
                let resp = select(ui, p, "provider", provider_text, provider_style, |ui| {
                    picked_provider = provider_menu(ui, p, providers, &choice.provider);
                });
                resp.widget_info(|| {
                    WidgetInfo::labeled(
                        Role::ComboBox,
                        ui.is_enabled(),
                        accessible_combo_label(role_label, "provider", provider_text),
                    )
                });
            });

            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = line_gap;
                field_head(ui, p, "Model", resolved.benchmark.as_ref(), label);
                let model_popup_id = ui.make_persistent_id("model");
                let menu_width = if egui::Popup::is_id_open(ui.ctx(), model_popup_id) || may_open {
                    model_menu_width(ui, &choice.provider, resolved.models, true)
                } else {
                    0.0
                };
                let model_style = SelectStyle {
                    icon: Some(Icon::Sparkles),
                    brand: resolved.model_brand,
                    tooltip: &model_tip,
                    width: Some(width),
                    menu_width,
                    inner_scroll: true,
                    ..Default::default()
                };
                let has_provider = !choice.provider.is_empty();
                let resp = ui
                    .add_enabled_ui(has_provider, |ui| {
                        select(ui, p, "model", &resolved.model_label, model_style, |ui| {
                            picked_model = model_menu(
                                ui,
                                p,
                                &choice.provider,
                                resolved.models,
                                choice.model.as_deref(),
                                true,
                                0.0,
                            );
                        })
                    })
                    .inner;
                resp.widget_info(|| {
                    WidgetInfo::labeled(
                        Role::ComboBox,
                        ui.is_enabled() && has_provider,
                        accessible_combo_label(role_label, "model", &resolved.model_label),
                    )
                });
            });
        });

        let has_thinking = !resolved.thinking_options.is_empty();
        if has_thinking {
            ui.add_space(8.0);
            let thinking_tip = format!("Thinking: {}", resolved.thinking_text);
            let thinking_style = SelectStyle {
                icon: Some(Icon::Brain),
                tooltip: &thinking_tip,
                width: Some(width),
                menu_width: thinking_menu_width(),
                ..Default::default()
            };
            ui.vertical(|ui| {
                ui.set_width(width);
                label(ui, "Thinking");
                let resp = select(ui, p, "thinking", &resolved.thinking_text, thinking_style, |ui| {
                    picked_thinking = thinking_popup(
                        ui,
                        p,
                        &choice.provider,
                        &resolved,
                        choice.thinking_option_id.as_deref(),
                    );
                });
                resp.widget_info(|| {
                    WidgetInfo::labeled(
                        Role::ComboBox,
                        ui.is_enabled(),
                        accessible_combo_label(role_label, "thinking", &resolved.thinking_text),
                    )
                });
            });
        }

        apply_picks(choice, picked_provider, picked_model, picked_thinking)
    })
    .inner
}

/// Compact inline pill pickers (provider, model, optional thinking effort, and optional
/// benchmark badge) sized to fit available width. Returns whether the user changed a selection.
pub(crate) fn show_inline(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    id: impl Hash + std::fmt::Debug,
    choice: &mut ModelChoice,
    role_label: &str,
    show_benchmark: bool,
) -> bool {
    ui.push_id(id, |ui| {
        let resolved = resolve_choice(providers, choice);
        let provider_text = if choice.provider.is_empty() {
            "Choose provider".to_owned()
        } else {
            resolved.provider_label.clone()
        };
        let provider_tip = provider_tooltip(choice, &resolved);
        let model_tip = model_tooltip(choice, &resolved);
        let may_open = may_open_select_menu(ui);
        let mut pills: Vec<Pill<'_>> = vec![Pill {
            icon: resolved.provider_icon,
            brand: resolved.provider_brand,
            text: Cow::Owned(provider_text),
            tooltip: provider_tip,
            tint: None,
            gauge: None,
        }];
        let model_idx = (!choice.provider.is_empty()).then(|| {
            pills.push(Pill {
                icon: Icon::Sparkles,
                brand: resolved.model_brand,
                text: Cow::Borrowed(resolved.model_label.as_ref()),
                tooltip: model_tip,
                tint: None,
                gauge: None,
            });
            pills.len() - 1
        });
        let thinking_idx = (!choice.provider.is_empty() && !resolved.thinking_options.is_empty())
            .then(|| {
                pills.push(Pill {
                    icon: Icon::Brain,
                    brand: None,
                    text: Cow::Owned(resolved.thinking_text.clone()),
                    tooltip: format!("Thinking: {}", resolved.thinking_text),
                    tint: None,
                    gauge: None,
                });
                pills.len() - 1
            });
        let widths = fit_pills(ui, &pills);
        let pill_text = |i: usize| if widths[i] > 0.0 { pills[i].text.as_ref() } else { "" };
        let style = |i: usize, menu_width: f32| SelectStyle {
            icon: Some(pills[i].icon),
            brand: pills[i].brand,
            tooltip: &pills[i].tooltip,
            max_text_width: widths[i],
            menu_width,
            ..Default::default()
        };
        let (mut picked_provider, mut picked_model, mut picked_thinking) = (None, None, None);
        ui.spacing_mut().item_spacing.x = 2.0;
        let resp = select(ui, p, "provider", pill_text(0), style(0, ui_row(260.0)), |ui| {
            picked_provider = provider_menu(ui, p, providers, &choice.provider);
        });
        resp.widget_info(|| {
            WidgetInfo::labeled(
                Role::ComboBox,
                ui.is_enabled(),
                accessible_combo_label(role_label, "provider", &pills[0].text),
            )
        });
        if let Some(i) = model_idx {
            let model_popup_id = ui.make_persistent_id("model");
            let menu_w = if egui::Popup::is_id_open(ui.ctx(), model_popup_id) || may_open {
                model_menu_width(ui, &choice.provider, resolved.models, true)
            } else {
                0.0
            };
            let resp = select(
                ui,
                p,
                "model",
                pill_text(i),
                SelectStyle {
                    inner_scroll: true,
                    ..style(i, menu_w)
                },
                |ui| {
                    picked_model = model_menu(
                        ui,
                        p,
                        &choice.provider,
                        resolved.models,
                        choice.model.as_deref(),
                        true,
                        0.0,
                    );
                },
            );
            resp.widget_info(|| {
                WidgetInfo::labeled(
                    Role::ComboBox,
                    ui.is_enabled(),
                    accessible_combo_label(role_label, "model", &pills[i].text),
                )
            });
        }
        if let Some(i) = thinking_idx {
            let resp = select(
                ui,
                p,
                "thinking",
                pill_text(i),
                style(i, thinking_menu_width()),
                |ui| {
                    picked_thinking = thinking_popup(
                        ui,
                        p,
                        &choice.provider,
                        &resolved,
                        choice.thinking_option_id.as_deref(),
                    );
                },
            );
            resp.widget_info(|| {
                WidgetInfo::labeled(
                    Role::ComboBox,
                    ui.is_enabled(),
                    accessible_combo_label(role_label, "thinking", &pills[i].text),
                )
            });
        }
        if show_benchmark
            && let Some(hint) = &resolved.benchmark
            && ui.available_width() >= 4.0 + badge_width(ui, &hint.short)
        {
            ui.add_space(4.0);
            show_benchmark_badge(ui, p, hint);
        }
        apply_picks(choice, picked_provider, picked_model, picked_thinking)
    })
    .inner
}

/// Reports whether the active subscription routing for `provider` has quota remaining.
/// Returns `None` when quota is unknown (e.g. API key or missing usage).
pub(crate) fn quota_ok(subscriptions: &SubscriptionsStateView, provider: &str) -> Option<bool> {
    let family = subscriptions.providers.get(provider)?;
    let accounts = subscriptions.accounts.iter().filter(|a| &a.family == family);
    let has_default = accounts.clone().any(|a| a.is_default);
    let mut found = false;
    let mut unknown = false;
    for account in accounts {
        if has_default && !subscriptions.auto_switch && !account.is_default {
            continue;
        }
        found = true;
        if account.disabled
            || account.limited_until.is_some()
            || account.problem().is_some()
            || matches!(account.status.as_str(), "disabled" | "limited")
        {
            continue;
        }
        if account.is_api() || account.usage.as_ref().is_some_and(|usage| usage.error.is_some()) {
            unknown = true;
            continue;
        }
        match account.max_used_percent() {
            Some(used) if used < 100.0 => return Some(true),
            Some(_) => {}
            None => unknown = true,
        }
    }
    (found && !unknown).then_some(false)
}

/// Available providers filtered by reported quota (preferring confirmed remaining quota,
/// falling back to unknown-quota providers while excluding known-limited ones).
pub(crate) struct EligibleProviders<'a> {
    pub providers: Vec<&'a ProviderSnapshotEntry>,
    pub confirmed_quota: bool,
}

pub(crate) fn eligible_providers<'a>(
    providers: &'a [ProviderSnapshotEntry],
    subscriptions: &SubscriptionsStateView,
) -> EligibleProviders<'a> {
    let mut confirmed = Vec::new();
    let mut unknown = Vec::new();
    for entry in providers.iter().filter(|entry| available(entry)) {
        match quota_ok(subscriptions, &entry.provider) {
            Some(true) => confirmed.push(entry),
            Some(false) => {}
            None => unknown.push(entry),
        }
    }
    if confirmed.is_empty() {
        EligibleProviders { providers: unknown, confirmed_quota: false }
    } else {
        EligibleProviders { providers: confirmed, confirmed_quota: true }
    }
}

/// Picks an available provider other than `except`, preferring `preferred` when present.
pub(crate) fn alternate_provider<'a>(
    providers: &[&'a ProviderSnapshotEntry],
    except: &str,
    preferred: &str,
) -> Option<&'a str> {
    providers
        .iter()
        .filter(|entry| available(entry) && entry.provider != except)
        .map(|entry| entry.provider.as_str())
        .min_by_key(|id| *id != preferred)
}

/// Benchmark candidate pools partitioned into Terminal-Bench 4.1 (coding/terminal work)
/// and GDPval-AA 2.1 (general reasoning/synthesis/judging).
#[derive(Default)]
pub(crate) struct RankedPools<'a> {
    pub terminal: Vec<benchmarks::Candidate<'a>>,
    pub work: Vec<benchmarks::Candidate<'a>>,
    pub terminal_priced: Vec<benchmarks::Candidate<'a>>,
    pub work_priced: Vec<benchmarks::Candidate<'a>>,
}

impl<'a> RankedPools<'a> {
    pub(crate) fn is_empty(&self) -> bool {
        self.terminal.is_empty() && self.work.is_empty()
    }

    pub(crate) fn pick(
        &self,
        value: bool,
    ) -> Result<(Option<benchmarks::Candidate<'a>>, Option<benchmarks::Candidate<'a>>), &'static str>
    {
        let choose = |quality: &[benchmarks::Candidate<'a>],
                      priced: &[benchmarks::Candidate<'a>],
                      tolerance| {
            let Some(best) = benchmarks::pick(quality, None) else {
                return Ok(None);
            };
            if !value {
                return Ok(Some(best));
            }
            benchmarks::pick_at_score(priced, Some(tolerance), best.score)
                .map(Some)
                .ok_or("No priced model meets the quality threshold for Best value.")
        };
        Ok((
            choose(&self.terminal, &self.terminal_priced, 10.0)?,
            choose(&self.work, &self.work_priced, 100.0)?,
        ))
    }
}

pub(crate) fn ranked_pools<'a>(
    store: &'a benchmarks::Benchmarks,
    eligible: &[&'a ProviderSnapshotEntry],
) -> RankedPools<'a> {
    let mut pools = RankedPools::default();
    for provider in eligible {
        for model in provider.models.iter().flatten() {
            if model.is_selectable == Some(false) || model.id.is_empty() {
                continue;
            }
            let [worker, other] = store.candidates(&provider.provider, &model.id, &model.label, false);
            pools.terminal.extend(worker);
            pools.work.extend(other);
            let [worker, other] = store.candidates(&provider.provider, &model.id, &model.label, true);
            pools.terminal_priced.extend(worker);
            pools.work_priced.extend(other);
        }
    }
    pools
}

/// The provider, model, score and price of a candidate. [`benchmarks::Candidate::origin`] tells
/// how it was measured.
pub(crate) fn describe_candidate(
    providers: &[ProviderSnapshotEntry],
    m: benchmarks::Candidate<'_>,
    unit: &str,
) -> String {
    let price = if m.cost.is_finite() {
        format!("${:.2} per task", m.cost)
    } else {
        "no known price".into()
    };
    let (provider, model) = (provider_name(providers, m.provider), model_name(providers, m.provider, m.id));
    format!("{provider} · {model} ({:.0}{unit}, {price})", m.score)
}

/// Snapshot attribution line and source links for benchmark-ranked presets.
pub(crate) fn show_benchmark_note(ui: &mut Ui, p: &Palette) {
    let store = benchmarks::current();
    let builtin = benchmarks::BUILTIN_SOURCE_LABEL;
    let source = if store.source == builtin { String::new() } else { format!(" and {builtin}") };
    let date = crate::display::calendar_date(&store.date, jiff::Timestamp::now().as_second());
    let note = format!(
        "Scores from {}{source}, {date}. Best value picks the lowest cost per task within 10 percentage points of the best Terminal-Bench 4.1 score or 100 Elo of the best GDPval-AA 2.1 score.",
        store.source,
    );
    ui.add(egui::Label::new(muted(p, &note)).wrap());
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (label, url) in [
            ("Terminal-Bench 4.1", benchmarks::TERMINAL_URL),
            ("GDPval-AA 2.1", benchmarks::GDPVAL_URL),
        ] {
            let resp = ui.link(RichText::new(label).font(ui_font(Weight::Regular, 13.0)));
            if resp.clicked() && !cfg!(test) {
                let external = ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd);
                if let Err(err) = crate::browser::open_link(ui.ctx(), url, None, external) {
                    log::warn!("failed to open benchmark link {url}: {err}");
                    crate::browser::request_toast(
                        ui.ctx(),
                        Toast::failed("Could not open the link").detail(err),
                    );
                }
            }
            crate::ui::link_menu::show_link_context_menu(&resp, p, url, None);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentModelDefinition;
    use egui::{Event, Modifiers, PointerButton, Rect, Shape, vec2};

    fn sample_providers() -> Vec<ProviderSnapshotEntry> {
        vec![
            ProviderSnapshotEntry {
                provider: "claude".into(),
                label: Some("Claude".into()),
                models: Some(vec![AgentModelDefinition {
                    id: "claude-opus-5-6".into(),
                    label: "Opus 5.6".into(),
                    provider: "claude".into(),
                    is_default: Some(true),
                    is_selectable: Some(true),
                    thinking_options: Some(vec![
                        ThinkingOption { id: "low".into(), label: "Low".into() },
                        ThinkingOption { id: "high".into(), label: "High".into() },
                    ]),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            ProviderSnapshotEntry {
                provider: "codex".into(),
                label: Some("Codex".into()),
                models: Some(vec![AgentModelDefinition {
                    id: "gpt-6.3-astra".into(),
                    label: "GPT-6.3 Astra".into(),
                    provider: "codex".into(),
                    is_default: Some(true),
                    is_selectable: Some(true),
                    ..Default::default()
                }]),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn ensure_default_provider_uses_slot_with_fallback() {
        let providers = sample_providers();
        let mut first = ModelChoice::default();
        ensure_default_provider(&mut first, &providers, 0);
        assert_eq!(first.provider, "claude");

        let mut second = ModelChoice::default();
        ensure_default_provider(&mut second, &providers, 1);
        assert_eq!(second.provider, "codex");

        let mut third = ModelChoice::default();
        ensure_default_provider(&mut third, &providers, 2);
        assert_eq!(third.provider, "claude");
    }

    #[test]
    fn benchmark_hint_returns_real_scores_and_none_for_unknown() {
        let store = benchmarks::Benchmarks::builtin();
        let hint = benchmark_hint(&store, "claude", "claude-opus-5-6", "Opus 5.6")
            .expect("built-in benchmark hint for claude-opus-5-6");
        assert!(hint.short.starts_with("Terminal-Bench ") || hint.short.ends_with(" Elo"), "{}", hint.short);
        assert!(!hint.short.starts_with("Terminal-Bench 0%"));
        assert!(!hint.tooltip.is_empty());
        assert!(benchmark_hint(&store, "unknown", "no-such-model-xyz", "").is_none());
        assert!(benchmark_hint(&store, "", "claude-opus-5-6", "").is_none());
    }

    #[test]
    fn apply_picks_resets_dependent_fields_and_preserves_on_same_provider() {
        let mut choice = ModelChoice {
            provider: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            thinking_option_id: Some("high".into()),
        };
        assert!(!apply_picks(&mut choice, Some("claude".into()), None, None));
        assert_eq!(choice.thinking_option_id.as_deref(), Some("high"));

        assert!(apply_picks(&mut choice, None, Some(Some("other".into())), None));
        assert_eq!(choice.model.as_deref(), Some("other"));
        assert_eq!(choice.thinking_option_id, None);

        choice.thinking_option_id = Some("low".into());
        assert!(apply_picks(&mut choice, Some("codex".into()), None, None));
        assert_eq!(choice.provider, "codex");
        assert_eq!(choice.model, None);
        assert_eq!(choice.thinking_option_id, None);
    }

    #[test]
    fn summary_line_includes_thinking_effort_and_omits_duplicates() {
        let providers = sample_providers();
        let choice = ModelChoice {
            provider: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            thinking_option_id: Some("high".into()),
        };
        assert_eq!(summary_line(&providers, &choice, ""), "Claude · Opus 5.6 · High");
        assert_eq!(summary_line(&providers, &choice, "Claude"), "Opus 5.6 · High");
    }

    #[test]
    fn fields_and_inline_render_accessible_pickers_thinking_and_benchmarks() {
        let providers = sample_providers();
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();

        let mut choice = ModelChoice {
            provider: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            thinking_option_id: None,
        };
        let mut time = 0.0;
        let mut run = |width: f32,
                       inline: bool,
                       choice: &mut ModelChoice,
                       events: Vec<Event>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let mut out = ctx.run_ui(input, |ui| {
                if inline {
                    ui.horizontal(|ui| {
                        changed = show_inline(
                            ui,
                            &state.palette,
                            &providers,
                            "inline_test",
                            choice,
                            "Judge",
                            true,
                        );
                    });
                } else {
                    changed = show_fields(
                        ui,
                        &state.palette,
                        &providers,
                        "fields_test",
                        choice,
                        "Worker",
                        &|ui, text| drop(ui.label(text)),
                    );
                }
            });
            let tree = out.platform_output.accesskit_update.take().unwrap();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            (changed, tree, texts)
        };

        // Fields mode at narrow and wide widths exposes Provider, Model, and Thinking combo boxes.
        for width in [340.0, 720.0] {
            let (_, tree, texts) = run(width, false, &mut choice, vec![]);
            for expected in [
                "Worker provider: Claude",
                "Worker model: Opus 5.6",
                "Worker thinking: Default",
            ] {
                assert!(
                    tree.nodes.iter().any(|(_, n)| n.label() == Some(expected)),
                    "missing {expected} at {width}"
                );
            }
            for (text, rect) in &texts {
                assert!(rect.right() <= width + 1.0, "{text} overflows {width}: {rect:?}");
            }
            let at = |name: &str| texts.iter().find(|(text, _)| text == name).unwrap().1;
            let gap = |field: &str, value: &str| at(value).center().y - at(field).center().y;
            assert_eq!(gap("Provider", "Claude"), gap("Model", "Opus 5.6"), "the badge moves no field");
        }

        // Open Thinking menu in fields mode and select "High".
        let (_, tree, _) = run(720.0, false, &mut choice, vec![]);
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Worker thinking: Default"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let pos = Pos2::new(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        run(720.0, false, &mut choice, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            run(
                720.0,
                false,
                &mut choice,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        let (_, _, texts) = run(720.0, false, &mut choice, vec![]);
        let high = texts.iter().rev().find(|(t, _)| t == "High").expect("High option").1.center();
        run(720.0, false, &mut choice, vec![Event::PointerMoved(high)]);
        let mut changed = false;
        for pressed in [true, false] {
            changed |= run(
                720.0,
                false,
                &mut choice,
                vec![Event::PointerButton {
                    pos: high,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            )
            .0;
        }
        assert!(changed);
        assert_eq!(choice.thinking_option_id.as_deref(), Some("high"));

        // Inline mode shows accessible combo boxes and benchmark badge when wide enough.
        let (_, tree, _) = run(640.0, true, &mut choice, vec![]);
        for expected in [
            "Judge provider: Claude",
            "Judge model: Opus 5.6",
            "Judge thinking: High",
        ] {
            assert!(
                tree.nodes.iter().any(|(_, n)| n.label() == Some(expected)),
                "missing inline {expected}"
            );
        }
        assert!(
            tree.nodes.iter().any(|(_, n)| {
                n.role() == egui::accesskit::Role::Label
                    && n.value().is_some_and(|v| v.starts_with("Benchmark "))
            }),
            "expected benchmark badge in inline mode"
        );
    }

    #[test]
    fn quota_ok_follows_account_routing() {
        use crate::plugins::{AccountUsage, SubscriptionAccount, UsageWindow};
        let mut subs = SubscriptionsStateView::default();
        subs.providers.insert("agent".into(), "codex".into());
        let account = |used_percent, is_default| SubscriptionAccount {
            family: "codex".into(),
            is_default,
            usage: Some(AccountUsage {
                windows: vec![UsageWindow { used_percent, ..Default::default() }],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(quota_ok(&subs, "agent"), None);
        subs.accounts = vec![account(100.0, true), account(10.0, false)];
        assert_eq!(quota_ok(&subs, "agent"), Some(false));
        subs.auto_switch = true;
        assert_eq!(quota_ok(&subs, "agent"), Some(true));
        subs.accounts[1].limited_until = Some("later".into());
        assert_eq!(quota_ok(&subs, "agent"), Some(false));
        subs.accounts[1].limited_until = None;
        subs.accounts[1].usage = None;
        assert_eq!(quota_ok(&subs, "agent"), None);
    }

    #[test]
    fn empty_providers_and_benchmark_note_render_without_overflow_on_narrow_widths() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let mut choice = ModelChoice::default();
        let width = 260.0;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 480.0))),
                ..Default::default()
            },
            |ui| {
                ui.set_max_width(width);
                show_fields(
                    ui,
                    &state.palette,
                    &[],
                    "empty_providers",
                    &mut choice,
                    "Worker",
                    &|ui, text| drop(ui.label(text)),
                );
                show_benchmark_note(ui, &state.palette);
            },
        );
        for clipped in &out.shapes {
            if let Shape::Text(text) = &clipped.shape {
                let rect = Rect::from_min_size(text.pos, text.galley.size());
                assert!(
                    rect.right() <= width + 1.0,
                    "text {:?} overflowed {width}: {rect:?}",
                    text.galley.text()
                );
            }
        }
        out.drop_without_applying_deltas();
    }
}
