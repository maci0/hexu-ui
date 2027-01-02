use super::daybreak::{
    daybreak_colors, daybreak_mode_row, daybreak_status, daybreak_tooltip,
    daybreak_unavailable_mode_row,
};
use super::plugins::{aot_select_tooltip, parse_max_percent, parse_trailing_percent};
use super::profiles::{self, Pick};
use super::usage::{account_gauge, account_tooltip, api_session_metrics, show_api_session_summary};
use super::{
    Pill, USAGE_PANEL_WIDTH, account_detail, current_usage, daybreak_pill, fit_account_pill,
    model_usage_row_height, options_menu_pill, permission_mode_menu_rows,
    permission_mode_menu_width, permission_mode_pill, picker_summary, quota_gauge,
    show_model_usage_submenu, show_options_menu, show_subscription_usage_card, usage_tone,
};
use crate::display::{is_cloud_provider, provider_entry_name, provider_name, unlisted_model_name};
use crate::icons::{BrandIcon, Icon};
use crate::plugins::{DaybreakState, SubscriptionAccount};
use crate::protocol::{AgentMode, AgentOptionControl, ProviderSnapshotEntry, thinking_label};
use crate::state::{AppState, LastPick, starting_thinking};
use crate::theme::{Palette, ui_font};
use crate::ui::subagents::pill_frame;
use crate::ui::widgets::{
    MenuRow, SelectStyle, menu_caption, menu_message, menu_row, menu_separator, menu_width, model_menu,
    model_menu_width, muted, paint_icon, row_galley_top, select, tooltip,
};
use egui::{Key, Pos2, Ui};
use fastframe_fonts::Weight;

pub(super) enum AccountPick {
    Switch(Option<String>, bool),
    Manage,
    Redeem(String),
    Fork(&'static str),
}

/// Selected agent metadata needed by the toolbar.
pub(super) struct AgentSettings<'a> {
    pub(super) provider: &'a str,
    pub(super) live_provider: &'a str,
    pub(super) providers: &'a [ProviderSnapshotEntry],
    pub(super) can_switch: bool,
    pub(super) staged: bool,
    pub(super) entry: Option<&'a ProviderSnapshotEntry>,
    pub(super) model: Option<&'a str>,
    pub(super) thinking: Option<&'a str>,
    pub(super) modes: &'a [AgentMode],
    pub(super) mode: Option<&'a str>,
    pub(super) option_controls: &'a [AgentOptionControl],
    pub(super) option_values: &'a serde_json::Map<String, serde_json::Value>,
    pub(super) accounts: &'a [&'a SubscriptionAccount],
    pub(super) account: Option<&'a str>,
    pub(super) subscriptions: &'a crate::plugins::SubscriptionsStateView,
    pub(super) route: Option<&'a crate::plugins::AgentRoute>,
    pub(super) refreshing_usage: bool,
    pub(super) show_all_limits: bool,
    pub(super) session_metrics: &'a [crate::protocol::AgentMetric],
    pub(super) follows_default: bool,
    pub(super) daybreak: Option<DaybreakState<'a>>,
    pub(super) model_slot: &'a crate::plugin_slots::SlotItems<'a>,
    pub(super) aot_selects: &'a [(String, String, crate::plugin_aot::PluginUiNode)],
    pub(super) microvm: Option<super::microvm::Chip>,
}

/// Provider switch menu with cloud providers listed below normal ones.
fn composer_provider_menu(ui: &mut Ui, p: &Palette, agent: &AgentSettings<'_>) -> Option<String> {
    let mut picked = None;
    let count = crate::ui::new_workspace::show_cloud_separated(
        ui,
        p,
        agent.providers.iter().filter(|entry| entry.enabled != Some(false)),
        |entry| is_cloud_provider(&entry.provider),
        |ui, entry| {
            let usable = entry.error.is_none();
            let label = provider_name(agent.providers, &entry.provider);
            let detail = if !usable {
                "Unavailable"
            } else if agent.staged && entry.provider == agent.live_provider {
                "current"
            } else {
                ""
            };
            let brand = BrandIcon::for_provider(&entry.provider);
            let row = MenuRow {
                icon: brand.is_none().then(|| Icon::for_provider(&entry.provider)),
                brand,
                label: &label,
                detail,
                selected: agent.provider == entry.provider,
                ..Default::default()
            };
            let clicked = ui
                .add_enabled_ui(usable || entry.provider == agent.live_provider, |ui| {
                    menu_row(ui, p, row).clicked()
                })
                .inner;
            if clicked && agent.provider != entry.provider {
                picked = Some(entry.provider.clone());
            }
        },
    );
    if count == 0 {
        menu_message(ui, p, "No enabled providers");
    }
    picked
}

pub(super) enum StagedSwitchAction {
    SwitchNow,
    Cancel,
}

/// Draws a dismissible pill above the composer when a provider switch is staged.
pub(super) fn show_staged_switch_pill(
    ui: &mut Ui,
    p: &Palette,
    provider_id: &str,
    provider_label: &str,
    queued: bool,
    can_switch_now: bool,
) -> Option<StagedSwitchAction> {
    let mut action = None;
    let text = if queued {
        format!("Switch to {provider_label} after turn")
    } else {
        format!("Switch to {provider_label} on send")
    };
    let font = ui_font(Weight::Medium, 12.0);
    let galley = ui.painter().layout_no_wrap(text, font.clone(), p.accent_text());
    let width = 14.0 + 6.0 + galley.size().x + 6.0 + 12.0;
    let (rect, resp, _) = pill_frame(ui, p, width, true);
    let cy = rect.center().y;
    paint_icon(ui, Icon::for_provider(provider_id), Pos2::new(rect.left() + 7.0, cy), 14.0, p.accent_text());
    let at = Pos2::new(rect.left() + 20.0, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(at, galley, p.accent_text());
    paint_icon(ui, Icon::X, Pos2::new(rect.right() - 6.0, cy), 12.0, p.foreground_muted);
    let tip = "Cancel the switch";
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    if tooltip(resp, p, tip, None).clicked() {
        action = Some(StagedSwitchAction::Cancel);
    }
    if can_switch_now {
        let galley = ui.painter().layout_no_wrap("Switch now".into(), font, p.accent_text());
        let width = 12.0 + 5.0 + galley.size().x;
        let (rect, resp, _) = pill_frame(ui, p, width, true);
        let cy = rect.center().y;
        paint_icon(ui, Icon::ArrowRight, Pos2::new(rect.left() + 6.0, cy), 12.0, p.accent_text());
        let at = Pos2::new(rect.left() + 17.0, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(at, galley, p.accent_text());
        let tip = format!("Migrate this session to {provider_label} now");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
        if tooltip(resp, p, &tip, None).clicked() {
            action = Some(StagedSwitchAction::SwitchNow);
        }
    }
    action
}

/// Bind the shared controls to the unsent draft. Never issue live agent mutations here.
pub(in crate::ui) fn show_draft_settings(ui: &mut Ui, p: &Palette, state: &mut AppState) {
    let use_subscriptions = state.use_builtin_subscriptions();
    let refreshing_usage = state.subscriptions_refreshing;
    let show_all_limits = state.config.show_all_usage_limits;
    // The daemon decides whether the login may use it once the chat has started.
    let request = |requested| DaybreakState { requested, blocked: None, pending: false, error: None };
    let daybreak = state.offers_daybreak_for_draft().then(|| state.new_workspace.daybreak.unwrap_or(true));
    let controls_key = state.new_workspace_controls_key();
    let draft_options_snapshot = state.new_workspace.provider_options.clone();
    let cached_controls = state.ensure_provider_controls_loaded(controls_key, &draft_options_snapshot);
    let (option_controls, effective_options) = match cached_controls {
        Some(c) if c.error.is_none() => {
            let mut merged = c.default_options;
            for (k, v) in &state.new_workspace.provider_options {
                if v.is_null() {
                    merged.remove(k);
                } else {
                    merged.insert(k.clone(), v.clone());
                }
            }
            (c.controls, merged)
        }
        _ => (Vec::new(), state.new_workspace.provider_options.clone()),
    };
    let microvm = super::microvm::draft(ui, state);
    let model_slot = crate::plugin_slots::items(&state.config, &state.aot_plugins, crate::plugin_slots::Slot::ModelSelector);
    let mut model_slot_event = None;
    let draft = &state.new_workspace;
    let subscriptions = &state.subscriptions;
    let entry = state.providers.iter().find(|e| e.provider == draft.provider);
    let route_family = (use_subscriptions && subscriptions.show_composer_pill)
        .then(|| subscriptions.providers.get(&draft.provider))
        .flatten();
    let accounts: Vec<&SubscriptionAccount> = route_family
        .map(|family| {
            subscriptions
                .accounts
                .iter()
                .filter(|a| a.family == *family && a.selectable(subscriptions.auto_switch))
                .collect()
        })
        .unwrap_or_default();
    let chosen_account = match draft.subscription_account_id.as_deref() {
        Some(id) => accounts.iter().find(|a| a.id == id),
        None => route_family
            .and_then(|family| subscriptions.next_account.get(family).or_else(|| subscriptions.paced_next.get(family)))
            .and_then(|id| accounts.iter().find(|a| a.id == *id))
            .or_else(|| accounts.iter().find(|a| a.next_agent_until.is_some()))
            .or_else(|| accounts.iter().find(|a| a.is_default)),
    }
    .copied();
    let mut picked_provider = None;
    let mut picked_model = None;
    let mut picked_thinking = None;
    let mut picked_mode = None;
    let mut picked_option = None;
    let mut picked_account = None;
    let mut picked_profile = None;
    let mut toggle_daybreak = None;
    let mut refresh_usage = false;
    let button = show_agent_settings(
        ui, p,
        &AgentSettings {
            provider: &draft.provider,
            live_provider: &draft.provider,
            providers: &state.providers,
            can_switch: true,
            staged: false,
            entry,
            model: draft.model.as_deref(),
            thinking: draft.thinking_option_id.as_deref(),
            modes: entry.and_then(|e| e.modes.as_deref()).unwrap_or(&[]),
            mode: draft.mode_id.as_deref().or_else(|| entry.and_then(|e| e.default_mode_id.as_deref())),
            option_controls: &option_controls,
            option_values: &effective_options,
            accounts: &accounts,
            account: chosen_account.map(|a| a.id.as_str()),
            subscriptions,
            route: None,
            refreshing_usage,
            show_all_limits,
            session_metrics: &[],
            follows_default: draft.subscription_account_id.is_none(),
            daybreak: daybreak.map(request),
            model_slot: &model_slot,
            aot_selects: &[],
            microvm: None,
        },
        Toolbar::Draft(microvm.as_ref()),
        Some((state, &mut picked_profile)),
        &mut picked_provider, &mut picked_model, &mut picked_thinking, &mut picked_mode,
        &mut picked_option, &mut picked_account, &mut toggle_daybreak, &mut refresh_usage,
        &mut model_slot_event,
    );
    let AppState { config, providers, new_workspace: draft, .. } = state;
    if let Some(enabled) = toggle_daybreak {
        draft.daybreak = Some(enabled);
    }
    let mut controls_input_changed = false;
    // A profile's own choices come back without it.
    let in_draft = draft.profile.is_none();
    let mut last_pick = None;
    if let Some(model) = picked_model {
        draft.model = model.clone();
        draft.model_picked |= in_draft;
        last_pick = Some(LastPick::Model(model));
        draft.thinking_option_id = starting_thinking(config, providers, &draft.provider, draft.model.as_deref());
        draft.thinking_picked = false;
        controls_input_changed = true;
    }
    if let Some(thinking) = picked_thinking {
        draft.thinking_option_id = thinking.clone();
        draft.thinking_picked |= in_draft;
        last_pick = Some(LastPick::Thinking(thinking));
        controls_input_changed = true;
    }
    if let Some(mode_id) = picked_mode {
        draft.mode_id = Some(mode_id.clone());
        draft.mode_picked |= in_draft;
        last_pick = Some(LastPick::Mode(mode_id));
        controls_input_changed = true;
    }
    if let Some((key, _, value)) = picked_option {
        if value.is_null() {
            draft.provider_options.remove(&key);
        } else {
            draft.provider_options.insert(key.clone(), value.clone());
        }
        draft.options_picked |= in_draft;
        last_pick = Some(LastPick::Option(key, value));
    }
    if let Some(AccountPick::Switch(account, _)) = picked_account {
        draft.subscription_account_id = account;
    }
    if let Some(provider) = picked_provider {
        draft.use_provider(provider);
        state.restore_last_picks();
        controls_input_changed = true;
    } else if let Some(pick) = last_pick {
        let provider = draft.provider.clone();
        state.remember_pick(&provider, pick);
    }
    match picked_profile {
        Some(Pick::Profile(id)) => { state.select_profile(&id); }
        Some(Pick::Clear) => {
            state.new_workspace.clear_profile();
            state.restore_last_picks();
        }
        Some(Pick::Manage) => profiles::manage(state),
        None => {}
    }
    if button.is_some_and(|response| response.clicked()) && let Some(toggle) = microvm {
        toggle.click(state);
    }
    if controls_input_changed {
        state.reconcile_draft_options_if_cached(&option_controls);
        let next_key = state.new_workspace_controls_key();
        let next_opts = state.new_workspace.provider_options.clone();
        state.ensure_provider_controls_loaded(next_key, &next_opts);
    }
    if let Some((plugin, event)) = model_slot_event {
        state.dispatch_aot_event(&plugin, &event, ui.ctx());
    }
    if refresh_usage {
        state.refresh_subscriptions_usage();
        ui.ctx().request_repaint();
    }
}

pub(super) enum Toolbar<'a> {
    Chat,
    Draft(Option<&'a super::microvm::Draft>),
}

/// Draws the provider, model, thinking, mode and account selects. When they do not fit, later pills
/// lose their text in order, and the first pill's text is cut last.
#[allow(clippy::too_many_arguments)]
pub(super) fn show_agent_settings(
    ui: &mut Ui,
    p: &Palette,
    agent: &AgentSettings<'_>,
    toolbar: Toolbar<'_>,
    mut profiles: Option<(&AppState, &mut Option<Pick>)>,
    new_provider: &mut Option<String>,
    new_model: &mut Option<Option<String>>,
    new_thinking: &mut Option<Option<String>>,
    new_mode: &mut Option<String>,
    new_option: &mut Option<(String, String, serde_json::Value)>,
    new_account: &mut Option<AccountPick>,
    toggle_daybreak: &mut Option<bool>,
    refresh_usage: &mut bool,
    aot_event: &mut Option<(String, crate::plugin_aot::PluginUiEvent)>,
) -> Option<egui::Response> {
    let draft = matches!(toolbar, Toolbar::Draft(_));
    let allow_default = draft || agent.staged;
    let models = agent.entry.and_then(|e| e.models.as_deref()).unwrap_or(&[]);
    let model = match agent.model {
        Some(id) => models.iter().find(|m| m.id == id),
        None => models.iter().find(|m| m.is_default == Some(true)),
    };
    let model_text = match (model, agent.model) {
        (None, None) if allow_default => "Provider default".into(),
        (Some(m), _) => m.name().into(),
        (_, Some(id)) => unlisted_model_name(id),
        _ => std::borrow::Cow::Borrowed("Default model"),
    };
    let model_brand = model
        .and_then(|m| BrandIcon::for_model(&m.id, m.name(), agent.provider))
        .or_else(|| {
            agent
                .model
                .and_then(|id| BrandIcon::for_model(id, &model_text, agent.provider))
        })
        .or_else(|| BrandIcon::for_provider(agent.provider))
        // The provider has its own pill then, so the same mark twice says nothing.
        .filter(|brand| !agent.can_switch || Some(*brand) != BrandIcon::for_provider(agent.provider));
    let provider_name_label = provider_entry_name(
        agent.provider,
        agent.entry.and_then(|e| e.label.as_deref()),
    );
    let mut pills = Vec::new();
    let provider_at = agent.can_switch.then(|| {
        pills.push(Pill {
            icon: Icon::for_provider(agent.provider),
            brand: BrandIcon::for_provider(agent.provider),
            text: provider_name_label.clone(),
            tooltip: if agent.staged {
                format!("Switching to {provider_name_label} on next message")
            } else {
                format!("Provider: {provider_name_label}")
            },
            tint: agent.staged.then_some(p.accent_bright),
            gauge: None,
        });
        pills.len() - 1
    });
    let model_at = {
        pills.push(Pill {
            icon: if agent.can_switch {
                Icon::Sparkles
            } else {
                Icon::for_provider(agent.provider)
            },
            brand: model_brand,
            tooltip: if allow_default && agent.model.is_none() && model.is_some() {
                format!("Model: {model_text} · Provider default")
            } else {
                format!("Model: {model_text} · {provider_name_label}")
            },
            text: model_text,
            tint: None,
            gauge: None,
        });
        pills.len() - 1
    };

    let thinking = model
        .and_then(|m| m.thinking_options.as_deref())
        .unwrap_or(&[]);
    let thinking_at = (!thinking.is_empty()).then(|| {
        let text = match agent.thinking {
            Some(id) => match thinking.iter().find(|o| o.id == id) {
                Some(option) => std::borrow::Cow::Borrowed(option.label.as_str()),
                None => std::borrow::Cow::Owned(thinking_label(id)),
            },
            None => std::borrow::Cow::Borrowed("Default"),
        };
        pills.push(Pill {
            icon: Icon::Brain,
            brand: None,
            tooltip: format!("Thinking: {text}"),
            text,
            tint: None,
            gauge: None,
        });
        pills.len() - 1
    });
    let mode_at = (!agent.modes.is_empty()).then(|| {
        pills.push(permission_mode_pill(p, agent.modes, agent.mode));
        pills.len() - 1
    });
    let resolved_model_id = model.map(|m| m.id.as_str()).or(agent.model).unwrap_or("");
    let options_at = options_menu_pill(
        p,
        agent.provider,
        resolved_model_id,
        agent.option_controls,
        agent.option_values,
    )
    .map(|pill| {
        pills.push(pill);
        pills.len() - 1
    });
    let account = match agent.account {
        Some(id) => agent.accounts.iter().find(|a| a.id == id),
        None => agent.accounts.iter().find(|a| a.is_default),
    };
    let active_api = account.filter(|a| !draft && a.is_api() && agent.account == Some(a.id.as_str()));
    let active_sub = account.copied().filter(|a| !a.is_api());
    let used = active_sub.and_then(current_usage);
    let running = agent
        .route
        .and_then(|r| r.pending_account_id.as_deref())
        .and_then(|id| agent.accounts.iter().find(|a| a.id == id));
    let account_at = (!agent.accounts.is_empty()).then(|| {
        let base = account.map_or("Account", |a| a.label.as_str());
        let text = match used {
            _ if running.is_some() => std::borrow::Cow::Owned(format!("{} → {base}", running.unwrap().label)),
            Some(pct) => std::borrow::Cow::Owned(format!("{base} · {pct:.0}% used")),
            None => std::borrow::Cow::Borrowed(base),
        };
        pills.push(Pill {
            icon: if account.is_some_and(|a| a.is_api()) { Icon::KeyRound } else { Icon::CircleUserRound },
            brand: None,
            text,
            tooltip: match account {
                Some(acc) => {
                    let detail = chat_account_detail(agent, acc);
                    format!("Account: {base}\n{detail}")
                }
                None => format!("Account: {base}"),
            },
            tint: used.and_then(usage_tone).map(|tone| tone.color(p)),
            gauge: active_sub.and_then(|account| account_gauge(p, account)),
        });
        pills.len() - 1
    });
    let aot_select_entries: Vec<(usize, &str, &str, crate::plugin_aot::ComposerSelect<'_>)> =
        agent
            .aot_selects
            .iter()
            .filter_map(|(pid, item_id, tree)| {
                let sel = tree.as_select()?;
                let icon = sel.icon.unwrap_or(Icon::CircleUserRound);
                let label_text = if sel.shown.is_empty() {
                    sel.label
                } else {
                    sel.shown
                };
                let pct = parse_trailing_percent(label_text);
                let tint = if icon == Icon::CircleAlert {
                    Some(p.status_warning)
                } else {
                    pct.and_then(usage_tone).map(|tone| tone.color(p))
                };
                let gauge = (icon != Icon::CircleAlert)
                    .then(|| pct.map(|used| quota_gauge(p, used)))
                    .flatten();
                pills.push(Pill {
                    icon,
                    brand: None,
                    text: std::borrow::Cow::Borrowed(label_text),
                    tooltip: aot_select_tooltip(&sel),
                    tint,
                    gauge,
                });
                Some((pills.len() - 1, pid.as_str(), item_id.as_str(), sel))
            })
            .collect();
    let eligible_daybreak = agent.daybreak.filter(|db| db.eligible());
    let daybreak_at = eligible_daybreak.map(|db| {
        if draft {
            let (text, tip, tint) = if db.requested {
                ("Daybreak if allowed", "Use Daybreak if the new login allows it", p.dot_running)
            } else {
                ("Daybreak off", "Start without Daybreak", p.status_danger)
            };
            pills.push(Pill {
                icon: Icon::Sunrise, brand: None, text: text.into(), tooltip: tip.into(),
                tint: Some(tint), gauge: None,
            });
            return pills.len() - 1;
        }
        let label = daybreak_status(Some(db));
        let colors = daybreak_colors(p, db);
        pills.push(Pill {
            icon: Icon::Sunrise,
            brand: None,
            text: std::borrow::Cow::Borrowed(label),
            tooltip: daybreak_tooltip(db),
            tint: Some(colors.text),
            gauge: None,
        });
        pills.len() - 1
    });
    let microvm = match toolbar {
        Toolbar::Chat => agent.microvm.as_ref(),
        Toolbar::Draft(toggle) => toggle.map(|toggle| &toggle.chip),
    };
    let microvm_at = microvm.map(|chip| {
        pills.push(chip.pill());
        pills.len() - 1
    });

    let profile_at = if draft {
        profiles.as_ref().and_then(|(state, _)| profiles::draft_pill(state, p)).map(|pill| {
            pills.push(pill);
            pills.len() - 1
        })
    } else {
        None
    };
    let limits_of = active_sub.filter(|_| agent.show_all_limits && running.is_none());
    let (widths, account_colors) = fit_account_pill(ui, p, &mut pills, account_at, limits_of);
    let style = |i: usize| SelectStyle {
        icon: Some(pills[i].icon),
        brand: pills[i].brand,
        gauge: pills[i].gauge,
        tooltip: &pills[i].tooltip,
        max_text_width: widths[i],
        menu_width: 220.0,
        tint: pills[i].tint,
        ..Default::default()
    };
    let text = |i: usize| if widths[i] > 0.0 { pills[i].text.as_ref() } else { "" };

    if let Some(i) = provider_at {
        let mut provider_style = style(i);
        provider_style.menu_width = 220.0;
        select(ui, p, "composer_provider", text(i), provider_style, |ui| {
            *new_provider = if draft {
                crate::ui::new_workspace::provider_menu(ui, p, agent.providers, agent.provider)
            } else {
                composer_provider_menu(ui, p, agent)
            };
        });
    }
    let may_open_menu = ui.input(|i| {
        i.pointer.any_released()
            || i.key_pressed(Key::Enter)
            || i.key_pressed(Key::Space)
    });
    let mut model_style = style(model_at);
    let model_popup_id = ui.make_persistent_id("composer_model");
    if egui::Popup::is_id_open(ui.ctx(), model_popup_id) || may_open_menu {
        model_style.menu_width = model_menu_width(ui, agent.provider, models, allow_default);
    }
    select(ui, p, "composer_model", text(model_at), model_style, |ui| {
        if !draft && let Some((state, picked)) = profiles.as_mut() {
            crate::ui::widgets::submenu_row(ui, p, Icon::Bot, "Agent profiles", |ui| {
                ui.set_width(360.0);
                crate::ui::widgets::menu_note(ui, p, "System prompts apply to new agents only.");
                **picked = super::profiles::profile_menu(ui, state, p, Some(agent.live_provider));
            });
            menu_separator(ui, p);
        }
        if let Some(event) = crate::plugin_slots::show(ui, p, agent.model_slot) {
            *aot_event = Some(event);
        }
        let below = if active_sub.is_some() { model_usage_row_height() } else { 0.0 };
        *new_model = model_menu(ui, p, agent.provider, models, agent.model, allow_default, below);
        if let Some(active) = active_sub {
            *refresh_usage |=
                show_model_usage_submenu(ui, p, "composer_model_usage", active, agent.refreshing_usage);
        }
    });
    if let Some(i) = thinking_at {
        let mut thinking_style = style(i);
        thinking_style.menu_width = crate::ui::widgets::thinking_menu_width();
        select(ui, p, "composer_thinking", text(i), thinking_style, |ui| {
            let id = model.map_or("", |m| m.id.as_str());
            if draft && menu_row(ui, p, MenuRow {
                icon: Some(Icon::Undo2), label: "Default", selected: agent.thinking.is_none(),
                ..Default::default()
            }).clicked() {
                *new_thinking = Some(None);
            }
            if let Some(choice) = crate::ui::widgets::thinking_menu(ui, p, thinking, agent.thinking, agent.provider, id) {
                *new_thinking = Some(Some(choice));
            }
        });
    }
    if let Some(i) = mode_at {
        let mut mode_style = style(i);
        let min_w = if agent.provider == "codex" && agent.daybreak.is_some() {
            252.0
        } else {
            220.0
        };
        let mode_popup_id = ui.make_persistent_id("composer_mode");
        let id = model.map_or("", |m| m.id.as_str());
        if egui::Popup::is_id_open(ui.ctx(), mode_popup_id) || may_open_menu {
            mode_style.menu_width =
                permission_mode_menu_width(ui, agent.provider, id, agent.modes, min_w);
        } else {
            mode_style.menu_width = min_w;
        }
        select(ui, p, "composer_mode", text(i), mode_style, |ui| {
            *new_mode = if draft {
                permission_mode_menu_rows(ui, p, agent.provider, resolved_model_id, agent.modes, agent.mode)
            } else {
                composer_mode_menu(ui, p, agent, id, toggle_daybreak)
            };
        });
    }
    if let Some(i) = options_at
        && let Some(change) = show_options_menu(
            ui,
            p,
            "composer_options",
            agent.provider,
            resolved_model_id,
            agent.option_controls,
            agent.option_values,
            &pills[i],
            widths[i],
            may_open_menu,
        )
    {
        *new_option = Some(change);
    }
    if let Some(i) = account_at {
        let mut account_style = style(i);
        account_style.colors = &account_colors;
        let account_popup_id = ui.make_persistent_id("composer_account");
        let movable = agent.route.is_none_or(|r| r.movable);
        let stays = !movable && account.is_some_and(|a| matches!(a.family.as_str(), "grok" | "muse"));
        let is_current = |a: &SubscriptionAccount| account.is_some_and(|current| current.id == a.id);
        // The other accounts then stand below their own caption.
        let continues = !movable && !stays;
        let label = |a: &SubscriptionAccount| {
            if a.is_default { format!("{} · Default", a.label) } else { a.label.clone() }
        };
        let need_details = egui::Popup::is_id_open(ui.ctx(), account_popup_id) || may_open_menu;
        let mut details: Vec<_> =
            if need_details { agent.accounts.iter().map(|a| (a, account_detail(a))).collect() } else { Vec::new() };
        if continues {
            details.sort_by_key(|(a, _)| !is_current(a));
        }
        if need_details {
            let shown = |a, detail: &String| picker_summary(a).unwrap_or_else(|| detail.clone());
            let rows: Vec<_> = details.iter().map(|(a, detail)| (label(a), shown(a, detail))).collect();
            account_style.menu_width = menu_width(ui, rows.iter().map(|(l, d)| (&**l, &**d))) + 22.0;
            if active_api.is_some() || active_sub.is_some() {
                account_style.menu_width = account_style.menu_width.max(USAGE_PANEL_WIDTH + 16.0);
            }
        }
        select(ui, p, "composer_account", text(i), account_style, |ui| {
            if let Some(active) = active_api {
                show_api_session_summary(ui, p, active, agent.session_metrics);
            } else if let Some(active) = active_sub {
                *refresh_usage |= show_subscription_usage_card(ui, p, active, agent.refreshing_usage);
            }
            if let Some(route) = agent.route {
                if let Some(waiting) = route.waiting.as_deref() {
                    menu_message(ui, p, &format!("Switch pending · {waiting}"));
                }
                if let Some(reason) = route.selection_reason.as_deref() {
                    menu_message(ui, p, &format!("Started here · {}", reason.replace('_', " ")));
                }
                if route.pinned {
                    menu_caption(
                        ui,
                        p,
                        if route.allow_limited { "Pinned past limit" } else { "Pinned to this account" },
                    );
                }
            }
            if stays {
                menu_message(ui, p, "This conversation stays on its account.");
            }
            if movable {
                let row = MenuRow {
                    icon: Some(Icon::Undo2),
                    label: if draft { "Automatic" } else if is_cloud_provider(agent.provider) { "Auto" } else { "Follow the default" },
                    selected: agent.follows_default,
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    *new_account = Some(AccountPick::Switch(None, false));
                }
            }
            let mut is_captioned = !continues;
            menu_separator(ui, p);
            for (i, (a, detail)) in details.iter().enumerate() {
                let current = is_current(a);
                if !is_captioned && !current {
                    if i > 0 {
                        menu_separator(ui, p);
                    }
                    menu_caption(ui, p, "Continue on");
                    is_captioned = true;
                }
                let gauge = (!a.is_api()).then(|| account_gauge(p, a)).flatten();
                let summary = picker_summary(a);
                let row = MenuRow {
                    icon: gauge.is_none().then_some(if a.is_api() { Icon::KeyRound } else { Icon::CircleUserRound }),
                    gauge,
                    label: &label(a),
                    detail: summary.as_deref().unwrap_or(detail),
                    usage_note: if summary.is_some() { detail } else { "" },
                    selected: !agent.follows_default && current,
                    ..Default::default()
                };
                let enabled =
                    !stays && a.selectable(agent.subscriptions.auto_switch) && (!current || agent.follows_default);
                if ui.add_enabled_ui(enabled, |ui| menu_row(ui, p, row)).inner.clicked() {
                    *new_account = Some(AccountPick::Switch(Some(a.id.clone()), false));
                }
            }
            if draft { return; }
            if !agent.staged
                && let Some(&a) = account
            {
                menu_separator(ui, p);
                if movable && a.selectable(false) && !a.is_api() {
                    let pinned = agent.route.is_some_and(|r| r.allow_limited);
                    let row = MenuRow {
                        icon: Some(Icon::Pin),
                        label: "Stay on this account past its limit",
                        selected: pinned,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        *new_account = Some(AccountPick::Switch(Some(a.id.clone()), !pinned));
                    }
                }
                if a.usable_reset().is_some()
                    && menu_row(
                        ui,
                        p,
                        MenuRow { icon: Some(Icon::TimerReset), label: "Use a banked reset", ..Default::default() },
                    )
                    .clicked()
                {
                    *new_account = Some(AccountPick::Redeem(a.id.clone()));
                }
                let other = match a.family.as_str() {
                    "claude" => "codex",
                    "codex" => "claude",
                    _ => "",
                };
                let stand_in = |candidate: &SubscriptionAccount| {
                    candidate.status == "ready"
                        && candidate.selectable(true)
                        && (!candidate.is_api()
                            || agent.subscriptions.paid_api_fallback
                                && (candidate.fallback_eligible
                                    || candidate.azure.is_some()
                                    || candidate.bedrock.is_some()))
                };
                if a.status == "limited"
                    && !other.is_empty()
                    && !agent.accounts.iter().any(|c| stand_in(c))
                    && agent.subscriptions.accounts.iter().any(|c| c.family == other && stand_in(c))
                    && menu_row(
                        ui,
                        p,
                        MenuRow {
                            icon: Some(Icon::GitFork),
                            label: &format!("Continue on {} in a new agent", crate::display::provider_label(other)),
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    *new_account = Some(AccountPick::Fork("other"));
                }
                if a.family == "claude"
                    && agent.subscriptions.open_code_available
                    && menu_row(
                        ui,
                        p,
                        MenuRow {
                            icon: Some(Icon::GitFork),
                            label: "Continue on OpenCode in a new agent",
                            ..Default::default()
                        },
                    )
                    .clicked()
                {
                    *new_account = Some(AccountPick::Fork("opencode"));
                }
            }
            if menu_row(ui, p, MenuRow { icon: Some(Icon::Settings), label: "Manage accounts", ..Default::default() })
                .clicked()
            {
                *new_account = Some(AccountPick::Manage);
            }
        });
    }
    for (i, pid, item_id, sel) in aot_select_entries {
        let mut sel_style = style(i);
        let has_gauges = sel
            .options
            .iter()
            .any(|o| parse_max_percent(&o.detail).is_some());
        if !sel.options.is_empty() {
            sel_style.menu_width = menu_width(
                ui,
                sel.options
                    .iter()
                    .map(|o| (o.label.as_str(), o.detail.as_str())),
            ) + if has_gauges { 22.0 } else { 0.0 };
        }
        ui.add_enabled_ui(!sel.disabled, |ui| {
            select(
                ui,
                p,
                ("composer_aot_select", pid, item_id),
                text(i),
                sel_style,
                |ui| {
                    if sel.options.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.label(muted(p, sel.label));
                        });
                        ui.add_space(6.0);
                    }
                    for (idx, opt) in sel.options.iter().enumerate() {
                        if idx > 0 && opt.value == "manage" {
                            menu_separator(ui, p);
                        }
                        let gauge = has_gauges
                            .then(|| parse_max_percent(&opt.detail).map(|pct| quota_gauge(p, pct)))
                            .flatten();
                        let icon = if has_gauges && gauge.is_none() {
                            Some(match opt.value.as_str() {
                                "manage" => Icon::Users,
                                "follow" => Icon::Undo2,
                                _ => Icon::CircleUserRound,
                            })
                        } else {
                            None
                        };
                        let row = MenuRow {
                            icon,
                            gauge,
                            label: &opt.label,
                            detail: &opt.detail,
                            selected: opt.value == sel.value,
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked()
                            && opt.value != sel.value
                            && !opt.action_id.is_empty()
                        {
                            *aot_event = Some((
                                pid.to_owned(),
                                crate::plugin_aot::PluginUiEvent::Press(opt.action_id.clone()),
                            ));
                        }
                    }
                },
            );
        });
    }
    if let (Some(i), Some(db)) = (daybreak_at, eligible_daybreak)
        && daybreak_pill(ui, p, &pills[i], widths[i], db).clicked()
        && db.can_toggle()
    {
        *toggle_daybreak = Some(!db.requested);
    }
    let response = microvm_at.zip(microvm).map(|(i, chip)| chip.show(ui, p, &pills[i], widths[i]));
    if let (Some(i), Some((state, picked))) = (profile_at, profiles) {
        let style = SelectStyle { inner_scroll: true, menu_width: 380.0, ..style(i) };
        select(ui, p, "new_agent_profile", text(i), style, |ui| {
            *picked = profiles::profile_menu(ui, state, p, None);
        });
    }
    response
}

/// Renders the Mode picker menu rows, adding an interactive Daybreak toggle for eligible Codex
/// chats or a muted unavailable row with an info icon and reason tooltip when `paseo-daybreak` is
/// active on an unavailable Codex session.
fn composer_mode_menu(
    ui: &mut Ui,
    p: &Palette,
    agent: &AgentSettings<'_>,
    model_id: &str,
    toggle_daybreak: &mut Option<bool>,
) -> Option<String> {
    let picked = permission_mode_menu_rows(ui, p, agent.provider, model_id, agent.modes, agent.mode);
    if agent.provider == "codex"
        && let Some(db) = agent.daybreak
    {
        menu_separator(ui, p);
        if db.eligible() {
            if daybreak_mode_row(ui, p, db).clicked() {
                *toggle_daybreak = Some(!db.requested);
            }
        } else {
            daybreak_unavailable_mode_row(ui, p, db);
        }
    }
    picked
}

fn chat_account_detail(agent: &AgentSettings<'_>, account: &SubscriptionAccount) -> String {
    let mut detail = account_tooltip(account);
    if account.is_api() && agent.account == Some(account.id.as_str()) {
        for (label, value) in api_session_metrics(agent.session_metrics) {
            if let Some(value) = value {
                detail.push_str(&format!("\nSession {label}: {value}"));
            }
        }
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::{Tone, menu_row_height};
    use egui::{Color32, Modifiers};

    #[test]
    fn mode_menu_hides_daybreak_when_plugin_absent_or_non_codex() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let modes = vec![
            AgentMode { id: "default".into(), label: "Default".into(), ..Default::default() },
            AgentMode { id: "plan".into(), label: "Plan".into(), ..Default::default() },
        ];
        let hidden_cases = [
            ("codex", None),
            (
                "claude",
                Some(DaybreakState { requested: true, blocked: None, pending: false, error: None }),
            ),
            (
                "claude",
                Some(DaybreakState {
                    requested: false,
                    blocked: Some("Daybreak requires a confirmed hardware-key sign-in for this session."),
                    pending: false,
                    error: None,
                }),
            ),
        ];
        let empty_options = serde_json::Map::new();
        for (provider, daybreak) in hidden_cases {
            let settings = AgentSettings {
                provider,
                live_provider: provider,
                providers: &[],
                can_switch: false,
                staged: false,
                entry: None,
                model: None,
                thinking: None,
                modes: &modes,
                mode: Some("default"),
                option_controls: &[],
                option_values: &empty_options,
                accounts: &[],
                account: None,
                subscriptions: &Default::default(),
                route: None,
                refreshing_usage: false,
                show_all_limits: false,
                session_metrics: &[],
                follows_default: true,
                daybreak,
                model_slot: &[],
                aot_selects: &[],
                microvm: None,
            };
            let mut toggle = None;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(240.0);
                composer_mode_menu(ui, &state.palette, &settings, "", &mut toggle);
            });
            output.textures_delta.clear();
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            let has_separator = output
                .shapes
                .iter()
                .any(|item| matches!(&item.shape, egui::Shape::LineSegment { .. }));
            assert!(!has_separator, "unexpected separator for provider={provider}, daybreak={daybreak:?}");
            assert!(
                texts.iter().all(|t| !t.contains("Daybreak")),
                "Daybreak row must be hidden for provider={provider}, daybreak={daybreak:?}, got {texts:?}"
            );
            assert_eq!(toggle, None);
        }
    }

    #[test]
    fn mode_menu_shows_non_interactive_daybreak_unavailable_row_with_reason_tooltip() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;
        let modes = vec![
            AgentMode { id: "default".into(), label: "Default".into(), ..Default::default() },
            AgentMode { id: "plan".into(), label: "Plan".into(), ..Default::default() },
        ];
        let empty_options = serde_json::Map::new();
        let blocked_cases = [
            DaybreakState {
                requested: false,
                blocked: Some("Daybreak requires a confirmed hardware-key sign-in for this session."),
                pending: false,
                error: None,
            },
            DaybreakState {
                requested: true,
                blocked: Some("This model does not support Daybreak."),
                pending: true,
                error: Some("Sign in again"),
            },
        ];
        for (idx, db) in blocked_cases.into_iter().enumerate() {
            let base_time = (idx as f64 + 1.0) * 10.0;
            let reason = db.blocked.unwrap();
            let settings = AgentSettings {
                provider: "codex",
                live_provider: "codex",
                providers: &[],
                can_switch: false,
                staged: false,
                entry: None,
                model: None,
                thinking: None,
                modes: &modes,
                mode: Some("default"),
                option_controls: &[],
                option_values: &empty_options,
                accounts: &[],
                account: None,
                subscriptions: &Default::default(),
                route: None,
                refreshing_usage: false,
                show_all_limits: false,
                session_metrics: &[],
                follows_default: true,
                daybreak: Some(db),
                model_slot: &[],
                aot_selects: &[],
                microvm: None,
            };
            let mut toggle = None;
            let mut row_center = Pos2::ZERO;
            let mut out0 = ctx.run_ui(
                egui::RawInput {
                    time: Some(base_time),
                    events: vec![egui::Event::PointerMoved(Pos2::new(1.0, 1.0))],
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(240.0);
                    composer_mode_menu(ui, p, &settings, "", &mut toggle);
                    row_center = Pos2::new(120.0, ui.min_rect().bottom() - menu_row_height() * 0.5);
                },
            );
            out0.textures_delta.clear();
            let texts0: Vec<_> = out0
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            assert!(
                texts0.iter().any(|t| t == "Daybreak unavailable"),
                "expected 'Daybreak unavailable' row, got {texts0:?}"
            );
            // Non-interactive: no toggle knob circles painted.
            assert!(
                out0.shapes.iter().all(|item| !matches!(&item.shape, egui::Shape::Circle(_))),
                "unavailable row must not render a toggle switch or status dot"
            );

            // Move pointer over the row, hold still past tooltip_delay, and run the paint pass.
            let hover_start = egui::RawInput {
                time: Some(base_time + 0.1),
                events: vec![egui::Event::PointerMoved(row_center)],
                ..Default::default()
            };
            let mut out1 = ctx.run_ui(hover_start, |ui| {
                ui.set_width(240.0);
                composer_mode_menu(ui, p, &settings, "", &mut toggle);
            });
            out1.textures_delta.clear();
            let mut out2 = ctx.run_ui(
                egui::RawInput { time: Some(base_time + 2.0), ..Default::default() },
                |ui| {
                    ui.set_width(240.0);
                    composer_mode_menu(ui, p, &settings, "", &mut toggle);
                },
            );
            out2.textures_delta.clear();
            let mut out3 = ctx.run_ui(
                egui::RawInput { time: Some(base_time + 2.1), ..Default::default() },
                |ui| {
                    ui.set_width(240.0);
                    composer_mode_menu(ui, p, &settings, "", &mut toggle);
                },
            );
            out3.textures_delta.clear();
            let hover_texts: Vec<_> = out2
                .shapes
                .iter()
                .chain(&out3.shapes)
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            assert!(
                hover_texts.iter().any(|t| t.contains(reason)),
                "hover tooltip must explain '{reason}', got {hover_texts:?}"
            );

            // Clicking the unavailable row must NOT toggle Daybreak.
            for pressed in [true, false] {
                let click = egui::RawInput {
                    time: Some(base_time + 2.1),
                    events: vec![
                        egui::Event::PointerMoved(row_center),
                        egui::Event::PointerButton {
                            pos: row_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let mut out_click = ctx.run_ui(click, |ui| {
                    ui.set_width(240.0);
                    composer_mode_menu(ui, p, &settings, "", &mut toggle);
                });
                out_click.textures_delta.clear();
            }
            assert_eq!(toggle, None, "clicking unavailable row must not toggle Daybreak");
        }
    }

    #[test]
    fn mode_menu_renders_interactive_daybreak_toggle_with_blue_vs_red_indicator() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;
        let modes = vec![AgentMode { id: "default".into(), label: "Default".into(), ..Default::default() }];

        let empty_options = serde_json::Map::new();
        let run_case = |db: DaybreakState<'_>, click: bool| {
            let settings = AgentSettings {
                provider: "codex",
                live_provider: "codex",
                providers: &[],
                can_switch: false,
                staged: false,
                entry: None,
                model: None,
                thinking: None,
                modes: &modes,
                mode: Some("default"),
                option_controls: &[],
                option_values: &empty_options,
                accounts: &[],
                account: None,
                subscriptions: &Default::default(),
                route: None,
                refreshing_usage: false,
                show_all_limits: false,
                session_metrics: &[],
                follows_default: true,
                daybreak: Some(db),
                model_slot: &[],
                aot_selects: &[],
                microvm: None,
            };
            // First pass measures layout and finds the Daybreak row center.
            let mut toggle = None;
            let mut row_center = Pos2::ZERO;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(240.0);
                composer_mode_menu(ui, p, &settings, "", &mut toggle);
                row_center = Pos2::new(120.0, ui.min_rect().bottom() - menu_row_height() * 0.5);
            });
            output.textures_delta.clear();
            if !click {
                return (output.shapes, toggle);
            }
            // Simulate mouse press then release on the Daybreak row.
            let press = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(row_center),
                    egui::Event::PointerButton {
                        pos: row_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let mut out1 = ctx.run_ui(press, |ui| {
                ui.set_width(240.0);
                composer_mode_menu(ui, p, &settings, "", &mut toggle);
            });
            out1.textures_delta.clear();
            let release = egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(row_center),
                    egui::Event::PointerButton {
                        pos: row_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let mut out2 = ctx.run_ui(release, |ui| {
                ui.set_width(240.0);
                composer_mode_menu(ui, p, &settings, "", &mut toggle);
            });
            out2.textures_delta.clear();
            (out2.shapes, toggle)
        };

        let has_circle_color = |shapes: &[egui::epaint::ClippedShape], color: Color32| {
            shapes
                .iter()
                .any(|item| matches!(&item.shape, egui::Shape::Circle(c) if c.fill == color))
        };
        let texts_of = |shapes: &[egui::epaint::ClippedShape]| -> Vec<String> {
            shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };

        // Daybreak ON -> Blue dot/track, "Daybreak on", clicking requests false.
        let on = DaybreakState { requested: true, blocked: None, pending: false, error: None };
        let (shapes_on, toggle_on) = run_case(on, true);
        assert!(texts_of(&shapes_on).iter().any(|t| t == "Daybreak on"));
        assert!(has_circle_color(&shapes_on, Tone::Info.fill(p)), "ON row must paint Info blue dot");
        assert_eq!(toggle_on, Some(false));

        // Daybreak OFF -> Red dot/track, "Daybreak off", clicking requests true.
        let off = DaybreakState { requested: false, blocked: None, pending: false, error: None };
        let (shapes_off, toggle_off) = run_case(off, true);
        assert!(texts_of(&shapes_off).iter().any(|t| t == "Daybreak off"));
        assert!(has_circle_color(&shapes_off, Tone::Danger.fill(p)), "OFF row must paint Danger red dot");
        assert_eq!(toggle_off, Some(true));

        // Pending and error states -> Warning indicator + clear labels.
        let pending = DaybreakState { requested: true, blocked: None, pending: true, error: None };
        let (shapes_pending, _) = run_case(pending, false);
        assert!(texts_of(&shapes_pending).iter().any(|t| t == "Daybreak (next turn)"));
        assert!(has_circle_color(&shapes_pending, Tone::Warning.fill(p)));

        let err = DaybreakState { requested: false, blocked: None, pending: false, error: Some("err") };
        let (shapes_err, _) = run_case(err, false);
        assert!(texts_of(&shapes_err).iter().any(|t| t == "Daybreak (unconfirmed)"));
        assert!(has_circle_color(&shapes_err, Tone::Warning.fill(p)));
    }

    #[test]
    fn composer_settings_hides_daybreak_pill_when_ineligible_and_shows_blue_vs_red_when_eligible() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;
        let modes = vec![AgentMode { id: "default".into(), label: "Default".into(), ..Default::default() }];

        let empty_options = serde_json::Map::new();
        let render_bar = |daybreak: Option<DaybreakState<'_>>| {
            let settings = AgentSettings {
                provider: "codex",
                live_provider: "codex",
                providers: &[],
                can_switch: false,
                staged: false,
                entry: None,
                model: Some("gpt-5.3-codex"),
                thinking: None,
                modes: &modes,
                mode: Some("default"),
                option_controls: &[],
                option_values: &empty_options,
                accounts: &[],
                account: None,
                subscriptions: &Default::default(),
                route: None,
                refreshing_usage: false,
                show_all_limits: false,
                session_metrics: &[],
                follows_default: true,
                daybreak,
                model_slot: &[],
                aot_selects: &[],
                microvm: None,
            };
            let mut new_provider = None;
            let mut new_model = None;
            let mut new_thinking = None;
            let mut new_mode = None;
            let mut new_option = None;
            let mut new_account = None;
            let mut toggle_daybreak = None;
            let mut refresh_usage = false;
            let mut aot_event = None;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(720.0);
                ui.horizontal(|ui| {
                    show_agent_settings(
                        ui,
                        p,
                        &settings,
                        Toolbar::Chat,
                        None,
                        &mut new_provider,
                        &mut new_model,
                        &mut new_thinking,
                        &mut new_mode,
                        &mut new_option,
                        &mut new_account,
                        &mut toggle_daybreak,
                        &mut refresh_usage,
                        &mut aot_event,
                    );
                });
            });
            output.textures_delta.clear();
            output.shapes
        };

        let texts_of = |shapes: &[egui::epaint::ClippedShape]| -> Vec<String> {
            shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect()
        };
        let has_circle_color = |shapes: &[egui::epaint::ClippedShape], color: Color32| {
            shapes
                .iter()
                .any(|item| matches!(&item.shape, egui::Shape::Circle(c) if c.fill == color))
        };

        // Ineligible / absent -> no Daybreak pill in the composer bar.
        assert!(texts_of(&render_bar(None)).iter().all(|t| !t.contains("Daybreak")));
        let blocked = DaybreakState {
            requested: true,
            blocked: Some("Daybreak requires a confirmed hardware-key sign-in for this session."),
            pending: false,
            error: None,
        };
        assert!(texts_of(&render_bar(Some(blocked))).iter().all(|t| !t.contains("Daybreak")));

        // Eligible ON -> Blue pill with "Daybreak on".
        let on = DaybreakState { requested: true, blocked: None, pending: false, error: None };
        let shapes_on = render_bar(Some(on));
        assert!(texts_of(&shapes_on).iter().any(|t| t == "Daybreak on"));
        assert!(has_circle_color(&shapes_on, Tone::Info.fill(p)));

        // Eligible OFF -> Red pill with "Daybreak off".
        let off = DaybreakState { requested: false, blocked: None, pending: false, error: None };
        let shapes_off = render_bar(Some(off));
        assert!(texts_of(&shapes_off).iter().any(|t| t == "Daybreak off"));
        assert!(has_circle_color(&shapes_off, Tone::Danger.fill(p)));
    }

    #[test]
    fn composer_provider_menu_puts_cloud_providers_below_a_line_and_names_grok_build() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let entry = |provider: &str, label: &str| ProviderSnapshotEntry {
            provider: provider.into(),
            label: Some(label.into()),
            ..Default::default()
        };
        let providers = vec![
            entry("claude", "Claude"),
            entry("antigravity-cloud", "Antigravity Cloud"),
            entry("grok-cloud", "Grok Build Cloud"),
            entry("grok", "Grok"),
        ];
        let settings = AgentSettings {
            provider: "claude",
            live_provider: "claude",
            providers: &providers,
            can_switch: true,
            staged: false,
            entry: providers.first(),
            model: None,
            thinking: None,
            modes: &[],
            mode: None,
            option_controls: &[],
            option_values: &serde_json::Map::new(),
            accounts: &[],
            account: None,
            subscriptions: &Default::default(),
            route: None,
            refreshing_usage: false,
            show_all_limits: false,
            session_metrics: &[],
            follows_default: false,
            daybreak: None,
            model_slot: &[],
            aot_selects: &[],
            microvm: None,
        };
        let mut output = ctx.run_ui(Default::default(), |ui| {
            composer_provider_menu(ui, &state.palette, &settings);
        });
        output.textures_delta.clear();
        let mut rows: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some((text.pos.y, text.galley.text().to_owned())),
                egui::Shape::LineSegment { points, .. } => Some((points[0].y, "-".to_owned())),
                _ => None,
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let rows: Vec<_> = rows.into_iter().map(|(_, text)| text).collect();
        assert_eq!(rows, ["Claude", "Grok Build", "-", "Antigravity Cloud", "Grok Build Cloud"]);
    }

    #[test]
    fn account_pill_lists_all_limits_then_the_highest_then_only_its_ring() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let p = &state.palette;
        let account: SubscriptionAccount = serde_json::from_value(serde_json::json!({
            "id": "a", "family": "codex", "label": "Work", "status": "ready", "isDefault": true,
            "usage": {"windows": [{"id": "five_hour", "usedPercent": 12}, {"id": "seven_day", "usedPercent": 40}]}
        })).unwrap();
        let other = SubscriptionAccount { id: "b".into(), label: "Home".into(), ..account.clone() };
        let switching = crate::plugins::AgentRoute { pending_account_id: Some("b".into()), ..Default::default() };
        let modes = vec![AgentMode { id: "default".into(), label: "Ask first".into(), ..Default::default() }];
        let render = |width: f32, show_all_limits, route| {
            let settings = AgentSettings {
                provider: "codex",
                live_provider: "codex",
                providers: &[],
                can_switch: false,
                staged: false,
                entry: None,
                model: Some("gpt-5.3-codex"),
                thinking: None,
                modes: &modes,
                mode: Some("default"),
                option_controls: &[],
                option_values: &serde_json::Map::new(),
                accounts: &[&account, &other],
                account: Some("a"),
                subscriptions: &Default::default(),
                route,
                refreshing_usage: false,
                show_all_limits,
                session_metrics: &[],
                follows_default: true,
                daybreak: None,
                model_slot: &[],
                aot_selects: &[],
                microvm: None,
            };
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.horizontal(|ui| {
                    ui.set_max_width(width);
                    show_agent_settings(
                        ui, p, &settings, Toolbar::Chat, None, &mut None, &mut None, &mut None, &mut None, &mut None, &mut None,
                        &mut None, &mut false, &mut None,
                    );
                });
            });
            output.textures_delta.clear();
            let texts: Vec<String> = output.shapes.iter().filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()).filter(|text| !text.is_empty()),
                _ => None,
            }).collect();
            texts
        };
        let wide = render(720.0, false, None);
        assert_eq!(wide[1..], ["Ask first", "Work · 40% used"]);
        assert_eq!(render(720.0, true, None)[1..], ["Ask first", "Work 5h 12% | 7d 40%"]);
        assert_eq!(render(720.0, true, Some(&switching))[1..], ["Ask first", "Home → Work"]);

        // Narrower and narrower, the account gives way first, and no figure is ever cut.
        let mut seen: Vec<Vec<String>> = Vec::new();
        for width in (200..720).rev().step_by(4) {
            let texts = render(width as f32, true, None);
            if seen.last() != Some(&texts) {
                seen.push(texts);
            }
        }
        assert_eq!(seen[0][1..], ["Ask first", "Work 5h 12% | 7d 40%"]);
        assert_eq!(seen[1][1..], ["Ask first", "Work 7d 40%"]);
        assert_eq!(seen[2][1..], ["Ask first"]);
    }
}
