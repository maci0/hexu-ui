//! What the Manager remembers, beside its chat: a list of facts to filter, sort, add, edit and delete,
//! with timestamp metadata and a button that has the Manager shorten them.

use super::{MARGIN, show_loading, show_waiting, tab_scroll};
use crate::diff_cache::format_file_size;
use crate::display::{plural, relative_time};
use crate::icons::Icon;
use crate::manager::{MEMORY_CATEGORIES, ManagerMemoryDraft, ManagerMemoryEntry, ManagerMemorySort};
use crate::pane::Pane;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::ui::composer::take_enter;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, IconButton, MenuRow, SelectStyle, TextButton, Tone,
    badge, busy_button, cached_no_wrap_galley, confirm_removal, empty_state, frame_ctx_uid,
    frame_render_metrics, growing_field, hairline, menu_row, muted, notice, search_field, select,
    text_field, tooltip,
};
use egui::{
    Align, CornerRadius, Frame, Id, Key, Label, Layout, Margin, Modifiers, Pos2, Rect, RichText,
    Role, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash as _, Hasher as _};
use std::sync::Arc;

/// Minimum gap between `created_at` and `updated_at` before both are shown on a card.
const MEANINGFUL_DIFF_SECS: i64 = 60;
const MAX_MEMORY_CACHE_ENTRIES: usize = 8;
const MAX_MEMORY_CARD_HEIGHTS: usize = 1024;
const CARD_GAP: f32 = 8.0;

#[derive(Debug)]
enum Action {
    Compress,
    Add,
    /// Answers the form for a new fact.
    Added(bool),
    Edit(String),
    /// Answers the form for the fact with this key.
    Edited(String, bool),
    AskDelete(String),
    /// Answers whether to delete the fact with this key.
    Delete(String, bool),
    SetSort(ManagerMemorySort),
    SetCategoryFilter(Option<String>),
    ClearFilters,
    DismissError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CardTimestamps {
    age: String,
    dates: String,
    tooltip: String,
}

fn parse_timestamp(raw: &str) -> Option<jiff::Timestamp> {
    raw.trim().parse::<jiff::Timestamp>().ok()
}

fn format_local_short_in_zone(
    ts: jiff::Timestamp,
    now_secs: i64,
    zone: &jiff::tz::TimeZone,
) -> String {
    let at = ts.to_zoned_datetime(zone.clone());
    let same_year = jiff::Timestamp::from_second(now_secs)
        .is_ok_and(|now| now.to_zoned_datetime(zone.clone()).year() == at.year());
    let pattern = if same_year { "%b %-d %H:%M" } else { "%b %-d, %Y %H:%M" };
    at.strftime(pattern).to_string()
}

fn format_local_full_in_zone(ts: jiff::Timestamp, zone: &jiff::tz::TimeZone) -> String {
    ts.to_zoned_datetime(zone.clone())
        .strftime("%b %-d, %Y %H:%M:%S (%:z)")
        .to_string()
}

fn has_meaningful_diff(created: Option<jiff::Timestamp>, updated: Option<jiff::Timestamp>) -> bool {
    matches!(
        (created, updated),
        (Some(c), Some(u)) if (u.as_second() - c.as_second()).abs() >= MEANINGFUL_DIFF_SECS
    )
}

fn format_tip_line(
    label: &str,
    raw: &str,
    parsed: Option<jiff::Timestamp>,
    zone: &jiff::tz::TimeZone,
) -> String {
    match parsed {
        Some(ts) => format!("{label}: {}", format_local_full_in_zone(ts, zone)),
        None if !raw.trim().is_empty() => format!("{label}: {}", raw.trim()),
        None => format!("{label}: unavailable"),
    }
}

fn card_timestamps_in_zone(
    entry: &ManagerMemoryEntry,
    sort: ManagerMemorySort,
    now_secs: i64,
    zone: &jiff::tz::TimeZone,
) -> CardTimestamps {
    let created = parse_timestamp(&entry.created_at);
    let updated = parse_timestamp(&entry.updated_at);
    let was_created = ("Created", created, entry.created_at.as_str());
    let was_updated = ("Updated", updated, entry.updated_at.as_str());
    // The time the list is sorted by comes first.
    let mut times = if sort == ManagerMemorySort::RecentlyCreated {
        [was_created, was_updated]
    } else {
        [was_updated, was_created]
    };
    if times[0].1.is_none() && times[1].1.is_some() {
        times.swap(0, 1);
    }
    // Schedules pane::changes_in for the next relative-time boundary.
    let age = times[0].1.map(|ts| relative_time(ts.as_second(), now_secs)).unwrap_or_default();
    let named = |(label, ts, raw): (&str, Option<jiff::Timestamp>, &str)| match ts {
        Some(ts) => Some(format!("{label} {}", format_local_short_in_zone(ts, now_secs, zone))),
        None if raw.trim().is_empty() => None,
        None => Some(format!("{label} {}", raw.trim().chars().take(16).collect::<String>())),
    };
    let dates = if has_meaningful_diff(created, updated) {
        times.into_iter().filter_map(named).collect::<Vec<_>>().join(" · ")
    } else {
        times.into_iter().find_map(named).unwrap_or_else(|| "No timestamp".to_owned())
    };

    let created_line = format_tip_line("Created", &entry.created_at, created, zone);
    let updated_line = format_tip_line("Updated", &entry.updated_at, updated, zone);
    let tooltip = format!("{created_line}\n{updated_line}");

    CardTimestamps {
        age,
        dates,
        tooltip,
    }
}

fn card_timestamps(
    entry: &ManagerMemoryEntry,
    sort: ManagerMemorySort,
    now_secs: i64,
) -> CardTimestamps {
    card_timestamps_in_zone(entry, sort, now_secs, &jiff::tz::TimeZone::system())
}

fn cmp_str_ci(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
        .then_with(|| a.cmp(b))
}

fn cmp_opt_ts_desc(a: Option<jiff::Timestamp>, b: Option<jiff::Timestamp>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn cmp_opt_ts_asc(a: Option<jiff::Timestamp>, b: Option<jiff::Timestamp>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn filter_and_sort_indices(
    entries: &[ManagerMemoryEntry],
    query: &str,
    category_filter: Option<&str>,
    sort: ManagerMemorySort,
) -> Vec<usize> {
    struct SortItem {
        idx: usize,
        created: Option<jiff::Timestamp>,
        updated: Option<jiff::Timestamp>,
        bytes: usize,
        words: usize,
    }
    let need_ts = matches!(
        sort,
        ManagerMemorySort::RecentlyUpdated
            | ManagerMemorySort::RecentlyCreated
            | ManagerMemorySort::OldestFirst
            | ManagerMemorySort::Category
    );
    let mut items: Vec<SortItem> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            category_filter.is_none_or(|cat| entry.category == cat) && is_match(entry, query)
        })
        .map(|(idx, entry)| SortItem {
            idx,
            created: if sort == ManagerMemorySort::RecentlyCreated {
                parse_timestamp(&entry.created_at)
            } else {
                None
            },
            updated: if need_ts && sort != ManagerMemorySort::RecentlyCreated {
                parse_timestamp(&entry.updated_at)
            } else {
                None
            },
            bytes: if sort == ManagerMemorySort::LargestFirst {
                entry.content_bytes()
            } else {
                0
            },
            words: if sort == ManagerMemorySort::LargestFirst {
                entry.content_words()
            } else {
                0
            },
        })
        .collect();

    items.sort_by(|a, b| {
        let ea = &entries[a.idx];
        let eb = &entries[b.idx];
        let primary = match sort {
            ManagerMemorySort::RecentlyUpdated => cmp_opt_ts_desc(a.updated, b.updated),
            ManagerMemorySort::RecentlyCreated => cmp_opt_ts_desc(a.created, b.created),
            ManagerMemorySort::OldestFirst => cmp_opt_ts_asc(a.updated, b.updated),
            ManagerMemorySort::NameAsc => cmp_str_ci(&ea.key, &eb.key),
            ManagerMemorySort::LargestFirst => b.bytes.cmp(&a.bytes).then_with(|| b.words.cmp(&a.words)),
            ManagerMemorySort::Category => cmp_str_ci(&ea.category, &eb.category)
                .then_with(|| cmp_opt_ts_desc(a.updated, b.updated)),
        };
        primary.then_with(|| cmp_str_ci(&ea.key, &eb.key))
    });

    items.into_iter().map(|item| item.idx).collect()
}

fn available_categories(entries: &[ManagerMemoryEntry]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        *counts.entry(entry.category.as_str()).or_insert(0) += 1;
    }
    let mut out = Vec::with_capacity(MEMORY_CATEGORIES.len() + counts.len());
    for category in MEMORY_CATEGORIES {
        let count = counts.remove(category).unwrap_or(0);
        out.push((category.to_owned(), count));
    }
    for (category, count) in counts {
        if !category.is_empty() {
            out.push((category.to_owned(), count));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MemoryCacheKey {
    entries_hash: u64,
    query: String,
    category_filter: Option<String>,
    sort: ManagerMemorySort,
}

#[derive(Clone, Debug)]
struct MemoryViewData {
    categories: Vec<(String, usize)>,
    shown_indices: Vec<usize>,
    shown_words: usize,
    shown_bytes: usize,
}

struct CachedMemoryView {
    key: MemoryCacheKey,
    data: Arc<MemoryViewData>,
    last_used: u64,
}

#[derive(Default)]
struct MemoryViewCacheStore {
    entries: Vec<CachedMemoryView>,
    clock: u64,
    hits: u64,
    rebuilds: u64,
}

#[derive(Default)]
struct MemoryCardHeightCache {
    layout_key: ([u32; 6], u64),
    heights: HashMap<(u64, bool, bool), f32>,
    hits: u64,
    misses: u64,
}

thread_local! {
    static MEMORY_VIEW_CACHE: RefCell<MemoryViewCacheStore> = RefCell::new(MemoryViewCacheStore::default());
    static MEMORY_CARD_HEIGHTS: RefCell<MemoryCardHeightCache> = RefCell::new(MemoryCardHeightCache::default());
}

fn hash_memory_entry(entry: &ManagerMemoryEntry) -> u64 {
    let mut h = crate::ui::widgets::FxHasher::default();
    entry.key.hash(&mut h);
    entry.value.hash(&mut h);
    entry.category.hash(&mut h);
    entry.tags.hash(&mut h);
    entry.created_at.hash(&mut h);
    entry.updated_at.hash(&mut h);
    h.finish()
}

fn hash_memory_entries(entries: &[ManagerMemoryEntry]) -> u64 {
    let mut h = crate::ui::widgets::FxHasher::default();
    entries.len().hash(&mut h);
    for entry in entries {
        hash_memory_entry(entry).hash(&mut h);
    }
    h.finish()
}

fn cached_memory_view(
    entries: &[ManagerMemoryEntry],
    query: &str,
    category_filter: Option<&str>,
    sort: ManagerMemorySort,
) -> Arc<MemoryViewData> {
    let entries_hash = hash_memory_entries(entries);
    MEMORY_VIEW_CACHE.with(|cell| {
        let mut store = cell.borrow_mut();
        store.clock = store.clock.wrapping_add(1);
        let clock = store.clock;

        if let Some(cached) = store.entries.iter_mut().find(|item| {
            item.key.entries_hash == entries_hash
                && item.key.sort == sort
                && item.key.query == query
                && item.key.category_filter.as_deref() == category_filter
        }) {
            cached.last_used = clock;
            let data = cached.data.clone();
            store.hits = store.hits.wrapping_add(1);
            return data;
        }

        let categories = available_categories(entries);
        let shown_indices = filter_and_sort_indices(entries, query, category_filter, sort);
        let (shown_words, shown_bytes) =
            shown_indices.iter().fold((0usize, 0usize), |(w, b), &idx| {
                let entry = &entries[idx];
                (w + entry.content_words(), b + entry.content_bytes())
            });
        let data = Arc::new(MemoryViewData {
            categories,
            shown_indices,
            shown_words,
            shown_bytes,
        });
        store.rebuilds = store.rebuilds.wrapping_add(1);
        if store.entries.len() >= MAX_MEMORY_CACHE_ENTRIES {
            if let Some((evict_idx, _)) = store
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, item)| item.last_used)
            {
                store.entries.swap_remove(evict_idx);
            }
        }
        store.entries.push(CachedMemoryView {
            key: MemoryCacheKey {
                entries_hash,
                query: query.to_owned(),
                category_filter: category_filter.map(str::to_owned),
                sort,
            },
            data: data.clone(),
            last_used: clock,
        });
        data
    })
}

fn estimate_card_height(entry: &ManagerMemoryEntry, width: f32, editing: bool, asks: bool) -> f32 {
    if editing {
        return ui_row(216.0);
    }
    let inner_w = (width - 24.0).max(80.0);
    let chars_per_line = (inner_w / ui_row(7.2)).max(12.0);
    let mut lines: f32 = 0.0;
    for line in entry.value.lines() {
        lines += (line.chars().count() as f32 / chars_per_line).ceil().max(1.0);
    }
    let value_h = lines.max(1.0) * ui_row(18.0);
    let confirm_h = if asks { ui_row(CONTROL_HEIGHT) + 8.0 } else { 0.0 };
    (ui_row(24.0) + value_h + ui_row(16.0) + ui_row(24.0) + 46.0 + confirm_h).ceil()
}

fn category_tone(category: &str) -> Tone {
    match category {
        "preference" => Tone::Accent,
        "sortie" => Tone::Success,
        "workflow" => Tone::Warning,
        _ => Tone::Neutral,
    }
}

/// Whether a fact holds the lower-case `query` in its key, text, category or a tag.
fn is_match(entry: &ManagerMemoryEntry, query: &str) -> bool {
    let has = |text: &String| text.to_lowercase().contains(query);
    query.is_empty()
        || has(&entry.key)
        || has(&entry.value)
        || has(&entry.category)
        || entry.tags.iter().any(has)
}

/// The Memory tab of the explorer beside the Manager's chat.
pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    if !state.manager_available() {
        if matches!(state.connection, ConnectionState::Connected(_)) {
            let detail = "Turn the Manager plugin on in Settings to see what it remembers.";
            let open_settings = TextButton::new(ButtonKind::Secondary, "Plugin settings");
            if empty_state(ui, p, Icon::Brain, "The Manager is off", detail, Some(open_settings)) {
                crate::ui::settings::open_plugins_section();
                state.open_view(crate::state::ActiveView::Settings);
            }
        } else {
            show_waiting(ui, p, &state.connection, "Loading memories");
        }
        return;
    }
    if !state.manager.memory.loaded && !state.manager.memory.loading {
        state.refresh_manager_memories();
    }
    let mut action = None;
    if (state.manager.memory.adding || state.manager.memory.editing_key.is_some())
        && ui.memory(|m| m.focused().is_none())
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        if state.manager.memory.adding {
            action = Some(Action::Added(false));
        } else if let Some(key) = state.manager.memory.editing_key.clone() {
            action = Some(Action::Edited(key, false));
        }
    }
    let count = state.manager.memory.entries.len();
    let query = state.manager.memory.filter.trim().to_lowercase();
    let category_filter = state.manager.memory.category_filter.clone();
    let sort = state.manager.memory.sort;
    let view = if count > 0 {
        Some(cached_memory_view(
            &state.manager.memory.entries,
            &query,
            category_filter.as_deref(),
            sort,
        ))
    } else {
        None
    };
    if let Some(view) = view.as_ref() {
        show_bar(ui, state, p, &view.categories, &mut action);
    }
    let area = ScrollArea::vertical()
        .id_salt("explorer_memory_scroll")
        .auto_shrink([false, false]);
    tab_scroll(ui, "explorer/memory", area, |ui, area| {
        area.show_viewport(ui, |ui, viewport| {
            let content_top = ui.cursor().top();
            Frame::new().inner_margin(Margin::same(MARGIN as i8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = CARD_GAP;
                show_facts(ui, state, p, view.as_deref(), content_top, viewport, &mut action);
            });
        })
    });
    if let Some(action) = action {
        apply(ui, state, action);
    }
}

fn show_bar(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    categories: &[(String, usize)],
    action: &mut Option<Action>,
) {
    let total_count = state.manager.memory.entries.len();
    let current_sort = state.manager.memory.sort;
    let current_category = state.manager.memory.category_filter.clone();
    let compress_tip = format!(
        "Ask {} to shorten the facts without losing any",
        state.manager_display_name()
    );
    let ensuring = state.manager.ensuring;

    Frame::new()
        .inner_margin(Margin::symmetric(MARGIN as i8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;

            let row_h = ui_row(CONTROL_HEIGHT);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), row_h),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if IconButton::new(Icon::Plus, "Add a fact")
                        .active(state.manager.memory.adding)
                        .show(ui, p)
                        .clicked()
                    {
                        *action = Some(if state.manager.memory.adding {
                            Action::Added(false)
                        } else {
                            Action::Add
                        });
                    }
                    let button = busy_button(
                        TextButton::new(ButtonKind::Secondary, "Compress").icon(Icon::Sparkles),
                        ensuring,
                    )
                    .show(ui, p);
                    if tooltip(button, p, &compress_tip, None).clicked() && !ensuring {
                        *action = Some(Action::Compress);
                    }
                    let width = ui.available_width().max(40.0);
                    let filter = &mut state.manager.memory.filter;
                    let resp = search_field(
                        ui,
                        p,
                        "manager_memory_filter",
                        filter,
                        "Filter memories",
                        width,
                    );
                    if resp.lost_focus()
                        && !filter.is_empty()
                        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                    {
                        filter.clear();
                        resp.request_focus();
                    }
                },
            );

            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), row_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let gap = 6.0;
                    ui.spacing_mut().item_spacing.x = gap;
                    let inner = (ui.available_width() - gap).max(0.0);
                    let sort_w = (inner * 0.54).floor().min(ui_row(180.0));
                    let cat_w = (inner - sort_w).floor().min(ui_row(168.0)).max(0.0);

                    let sort_style = SelectStyle {
                        icon: Some(Icon::Clock),
                        width: Some(sort_w),
                        menu_width: ui_row(204.0),
                        tooltip: "Sort memories",
                        ..Default::default()
                    };
                    select(ui, p, "memory_sort", current_sort.label(), sort_style, |ui| {
                        for option in ManagerMemorySort::ALL {
                            let row = MenuRow {
                                label: option.label(),
                                detail: option.detail(),
                                selected: option == current_sort,
                                ..Default::default()
                            };
                            if menu_row(ui, p, row).clicked() {
                                *action = Some(Action::SetSort(option));
                            }
                        }
                    });

                    let cat_label = current_category.as_deref().unwrap_or("All categories");
                    let cat_style = SelectStyle {
                        icon: Some(Icon::ListFilter),
                        width: Some(cat_w),
                        menu_width: ui_row(176.0),
                        tooltip: "Filter by category",
                        ..Default::default()
                    };
                    let total_detail = total_count.to_string();
                    select(ui, p, "memory_category_filter", cat_label, cat_style, |ui| {
                        let all_row = MenuRow {
                            label: "All categories",
                            detail: &total_detail,
                            selected: current_category.is_none(),
                            ..Default::default()
                        };
                        if menu_row(ui, p, all_row).clicked() {
                            *action = Some(Action::SetCategoryFilter(None));
                        }
                        for (cat, cat_count) in categories {
                            let detail = cat_count.to_string();
                            let row = MenuRow {
                                label: cat,
                                detail: &detail,
                                selected: current_category.as_deref() == Some(cat.as_str()),
                                ..Default::default()
                            };
                            if menu_row(ui, p, row).clicked() {
                                *action = Some(Action::SetCategoryFilter(Some(cat.clone())));
                            }
                        }
                    });
                },
            );
        });
    hairline(ui, p);
}

#[allow(clippy::too_many_arguments)]
fn show_facts(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    view: Option<&MemoryViewData>,
    content_top: f32,
    viewport: Rect,
    action: &mut Option<Action>,
) {
    if let Some(error) = &state.manager.memory.error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        if TextButton::new(ButtonKind::Secondary, "Dismiss").show(ui, p).clicked() {
            *action = Some(Action::DismissError);
        }
    }
    if state.manager.memory.adding
        && let Some(is_saved) = show_form(ui, p, "", "New fact", &mut state.manager.memory.add_draft)
    {
        *action = Some(Action::Added(is_saved));
    }
    if state.manager.memory.loading && !state.manager.memory.loaded {
        return show_loading(ui, p, "Loading memories");
    }
    let (count, words, bytes) = state.manager.memory.stats();
    if count == 0 {
        if !state.manager.memory.adding {
            let name = state.manager_display_name();
            let detail = format!(
                "{name} notes your preferences and workflows as you chat. You can also add facts yourself."
            );
            let add = TextButton::new(ButtonKind::Secondary, "Add a fact").icon(Icon::Plus);
            if empty_state(ui, p, Icon::Brain, "No memories yet", &detail, Some(add)) {
                *action = Some(Action::Add);
            }
        }
        return;
    }

    let query = state.manager.memory.filter.trim();
    let category_filter = state.manager.memory.category_filter.clone();
    let sort = state.manager.memory.sort;
    let has_filter = !query.is_empty() || category_filter.is_some();

    let Some(view) = view else {
        return;
    };
    let shown_indices = &view.shown_indices;
    let shown = shown_indices.len();

    if !has_filter {
        let summary = format!(
            "{} · {} · {}",
            plural(count, "fact"),
            plural(words, "word"),
            format_file_size(bytes as u64)
        );
        ui.label(muted(p, summary));
    } else if shown == 0 {
        let message = match (!query.is_empty(), category_filter.as_deref()) {
            (true, Some(_)) => "No facts match the filter in this category".to_owned(),
            (false, Some(cat)) => format!("No facts in {cat}"),
            _ => "No facts match the filter".to_owned(),
        };
        let clear = TextButton::new(ButtonKind::Secondary, "Clear filters").icon(Icon::X);
        if empty_state(ui, p, Icon::Search, "No matching facts", &message, Some(clear)) {
            *action = Some(Action::ClearFilters);
        }
        return;
    } else {
        let summary = format!(
            "{shown} of {} · {} · {}",
            plural(count, "fact"),
            plural(view.shown_words, "word"),
            format_file_size(view.shown_bytes as u64)
        );
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT)),
            Layout::right_to_left(Align::Center),
            |ui| {
                if TextButton::new(ButtonKind::Ghost, "Clear filters")
                    .show(ui, p)
                    .clicked()
                {
                    *action = Some(Action::ClearFilters);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(Label::new(muted(p, summary)).truncate());
                });
            },
        );
    }

    let entries = std::mem::take(&mut state.manager.memory.entries);
    let list_w = ui.available_width().max(80.0);
    let (ppp_bits, atlas_generation) = frame_render_metrics(ui.ctx());
    let layout_key = (
        [
            list_w.to_bits(),
            ui_px(13.0).to_bits(),
            ui_row(100.0).to_bits(),
            u32::from(p.has_classic_font()),
            ppp_bits,
            atlas_generation,
        ],
        frame_ctx_uid(),
    );
    let editing_key = state.manager.memory.editing_key.clone();
    let confirm_key = state.manager.memory.confirm_delete_key.clone();

    let mut tops = Vec::with_capacity(shown + 1);
    let mut card_keys = Vec::with_capacity(shown);
    let mut y = 0.0f32;
    MEMORY_CARD_HEIGHTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.layout_key != layout_key {
            cache.layout_key = layout_key;
            cache.heights.clear();
        }
        for &idx in shown_indices {
            let entry = &entries[idx];
            let is_editing = editing_key.as_deref() == Some(entry.key.as_str());
            let is_asks = confirm_key.as_deref() == Some(entry.key.as_str());
            let card_key = (hash_memory_entry(entry), is_editing, is_asks);
            let h = if let Some(&cached_h) = cache.heights.get(&card_key) {
                cache.hits = cache.hits.wrapping_add(1);
                cached_h
            } else {
                cache.misses = cache.misses.wrapping_add(1);
                estimate_card_height(entry, list_w, is_editing, is_asks)
            };
            tops.push(y);
            card_keys.push((card_key, h));
            y += h + CARD_GAP;
        }
    });
    let total_list_h = (y - CARD_GAP).max(0.0);
    tops.push(y);

    let list_offset = (ui.cursor().top() - content_top).max(0.0);
    let vis_min = (viewport.min.y - list_offset).max(0.0);
    let vis_max = (viewport.max.y - list_offset).max(0.0);
    let first = tops
        .partition_point(|&top| top < vis_min)
        .saturating_sub(1)
        .min(shown);
    let last = tops
        .partition_point(|&top| top <= vis_max)
        .min(shown);

    let (outer, _) = ui.allocate_exact_size(Vec2::new(list_w, total_list_h), Sense::hover());
    let mut height_changed = false;
    let mut measured_updates: Vec<((u64, bool, bool), f32)> = Vec::new();
    for pos in first..last {
        let idx = shown_indices[pos];
        let entry = &entries[idx];
        let (card_key, est_h) = card_keys[pos];
        let card_top = outer.top() + tops[pos];
        let slot = Rect::from_min_size(Pos2::new(outer.left(), card_top), Vec2::new(list_w, 10_000.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("memory_card", &entry.key))
                .max_rect(slot)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_width(list_w);
        child.spacing_mut().item_spacing.y = 0.0;
        let before_y = child.cursor().top();
        let memory = &mut state.manager.memory;
        if memory.editing_key.as_ref() == Some(&entry.key) {
            if let Some(is_saved) =
                show_form(&mut child, p, &entry.key, "Edit fact", &mut memory.edit_draft)
            {
                *action = Some(Action::Edited(entry.key.clone(), is_saved));
            }
        } else {
            let asks = memory.confirm_delete_key.as_ref() == Some(&entry.key);
            show_fact(&mut child, p, entry, sort, state.frame_now_secs, asks, action);
        }
        let actual_h = (child.cursor().top() - before_y).ceil();
        if actual_h > 0.0 && (actual_h - est_h).abs() > 1.0 {
            height_changed = true;
            measured_updates.push((card_key, actual_h));
        }
    }
    if !measured_updates.is_empty() {
        MEMORY_CARD_HEIGHTS.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.heights.len() + measured_updates.len() > MAX_MEMORY_CARD_HEIGHTS {
                cache.heights.clear();
            }
            for (k, h) in measured_updates {
                cache.heights.insert(k, h);
            }
        });
    }
    if height_changed {
        ui.ctx().request_repaint();
    }
    state.manager.memory.entries = entries;
}

fn apply(ui: &Ui, state: &mut AppState, action: Action) {
    let memory = &mut state.manager.memory;
    if matches!(action, Action::Add | Action::Edit(_)) {
        ui.data_mut(|d| d.insert_temp(focus_id(), ()));
    }
    match action {
        Action::Compress => state.compress_manager_memories(ui.ctx()),
        Action::Add => {
            memory.adding = true;
            memory.editing_key = None;
            memory.confirm_delete_key = None;
            memory.error = None;
        }
        Action::Added(true) => {
            let draft = memory.add_draft.clone();
            state.save_manager_memory(None, draft, true);
        }
        Action::Added(false) => {
            memory.adding = false;
            memory.add_draft = ManagerMemoryDraft::default();
            memory.error = None;
        }
        Action::Edit(key) => {
            if let Some(entry) = memory.entries.iter().find(|entry| entry.key == key) {
                memory.edit_draft = ManagerMemoryDraft::from_entry(entry);
                memory.editing_key = Some(key);
                memory.adding = false;
                memory.confirm_delete_key = None;
                memory.error = None;
            }
        }
        Action::Edited(key, true) => {
            let draft = memory.edit_draft.clone();
            state.save_manager_memory(Some(key), draft, false);
        }
        Action::Edited(_, false) => {
            memory.editing_key = None;
            memory.error = None;
        }
        Action::AskDelete(key) => {
            memory.confirm_delete_key = Some(key);
            memory.editing_key = None;
        }
        Action::Delete(key, true) => state.delete_manager_memory(key),
        Action::Delete(_, false) => memory.confirm_delete_key = None,
        Action::SetSort(sort) => {
            memory.sort = sort;
            memory.ui_rev = memory.ui_rev.wrapping_add(1);
        }
        Action::SetCategoryFilter(category) => {
            memory.category_filter = category;
            memory.ui_rev = memory.ui_rev.wrapping_add(1);
        }
        Action::ClearFilters => memory.clear_filters(),
        Action::DismissError => memory.error = None,
    }
    state.changes.pane(Pane::Explorer);
}

/// Set for the form that opens in the next frame, whose first empty field takes the focus.
fn focus_id() -> Id {
    Id::unique("memory_form_opened")
}

fn show_card(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    let radius = if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    };
    let frame = Frame::new().fill(p.surface1).stroke(Stroke::new(1.0, p.border));
    frame
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            content(ui);
        });
}

fn show_fact(
    ui: &mut Ui,
    p: &Palette,
    entry: &ManagerMemoryEntry,
    sort: ManagerMemorySort,
    now_secs: i64,
    asks: bool,
    action: &mut Option<Action>,
) {
    let timestamps = card_timestamps(entry, sort, now_secs);
    show_card(ui, p, |ui| {
        let row = Vec2::new(ui.available_width(), ui_row(24.0));
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !asks {
                let tip = format!("Delete {}", entry.key);
                if IconButton::new(Icon::Trash, &tip)
                    .small()
                    .danger()
                    .show(ui, p)
                    .clicked()
                {
                    *action = Some(Action::AskDelete(entry.key.clone()));
                }
                let tip = format!("Edit {}", entry.key);
                if IconButton::new(Icon::Pencil, &tip)
                    .small()
                    .show(ui, p)
                    .clicked()
                {
                    *action = Some(Action::Edit(entry.key.clone()));
                }
            }
            if !timestamps.age.is_empty() {
                let age = RichText::new(&timestamps.age)
                    .font(ui_font(Weight::Regular, 11.5))
                    .color(p.foreground_extra_muted);
                let age = ui.add(Label::new(age).sense(Sense::hover()));
                tooltip(age, p, &timestamps.tooltip, None);
                ui.add_space(4.0);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let font = ui_font(Weight::SemiBold, 13.0);
                let avail = ui.available_width();
                let key_resp = ui.add(
                    Label::new(RichText::new(&entry.key).font(font.clone()).color(p.foreground))
                        .truncate()
                        .sense(Sense::hover()),
                );
                if key_resp.contains_pointer() {
                    let full_w = cached_no_wrap_galley(
                        ui.painter(),
                        &entry.key,
                        font,
                        egui::Color32::PLACEHOLDER,
                    )
                    .size()
                    .x;
                    if full_w > avail + 1.0 {
                        tooltip(key_resp, p, &entry.key, None);
                    }
                }
            });
        });
        let text = RichText::new(&entry.value)
            .font(ui_font(Weight::Regular, 13.0))
            .color(p.foreground);
        ui.add(Label::new(text).wrap().selectable(true));
        let dates = RichText::new(&timestamps.dates)
            .font(ui_font(Weight::Regular, 11.0))
            .color(p.foreground_extra_muted);
        let dates = ui.add(Label::new(dates).truncate().sense(Sense::hover()));
        tooltip(dates, p, &timestamps.tooltip, None);
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(4.0);
            let category = entry.category.trim();
            if !category.is_empty() {
                badge(ui, p, category_tone(category), category);
            }
            for tag in &entry.tags {
                let clean = tag.trim().trim_start_matches('#');
                if !clean.is_empty() {
                    badge(ui, p, Tone::Neutral, &format!("#{clean}"));
                }
            }
        });
        if asks {
            ui.add_space(2.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT)),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if let Some(is_sure) = confirm_removal(ui, p, "Delete") {
                        *action = Some(Action::Delete(entry.key.clone(), is_sure));
                    }
                    ui.add_space(8.0);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(muted(p, "Delete this fact?")).truncate());
                    });
                },
            );
        }
    });
}

/// The fields of a fact. Returns whether to save them once that is known. Ctrl+Enter saves, and Escape
/// does not.
fn show_form(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    title: &str,
    draft: &mut ManagerMemoryDraft,
) -> Option<bool> {
    let mut answer = None;
    show_card(ui, p, |ui| {
        ui.label(RichText::new(title).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
        let width = ui.available_width();
        let is_complete = !draft.key.trim().is_empty() && !draft.value.trim().is_empty();
        // Before the field for the text takes the key as a new line.
        let fields = [("memory_key", id), ("memory_text", id)].map(|salt| ui.make_persistent_id(salt));
        let is_writing = ui.memory(|m| fields.iter().any(|field| m.has_focus(*field)));
        let saves = |ui: &Ui| is_complete && ui.input_mut(|i| take_enter(&mut i.events, |m| m.command));
        if is_writing && saves(ui) {
            answer = Some(true);
        }
        let key = text_field(
            ui,
            p,
            ("memory_key", id),
            &mut draft.key,
            "Name, such as release_day",
            width,
            FieldStyle::default(),
        );
        key.widget_info(|| WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), "Name of the fact"));
        let hint = "What to remember";
        let text = growing_field(ui, p, ("memory_text", id), &mut draft.value, hint, width);
        text.widget_info(|| WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), hint));
        if ui.data_mut(|d| d.remove_temp::<()>(focus_id())).is_some() {
            if draft.key.is_empty() { &key } else { &text }.request_focus();
        }
        let tags = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            show_category(ui, p, id, draft);
            let hint = "Tags: review, writing";
            let width = ui.available_width().max(40.0);
            let tags = text_field(
                ui,
                p,
                ("memory_tags", id),
                &mut draft.tags,
                hint,
                width,
                FieldStyle::default(),
            );
            tags.widget_info(|| {
                WidgetInfo::labeled(Role::TextInput, ui.is_enabled(), "Tags, separated by commas")
            });
            tags
        });
        let tags = tags.inner;
        if tags.has_focus() && saves(ui) {
            answer = Some(true);
        }
        // Escape closes the form whether a text field had focus or focus moved to a button/select.
        let escape_from_field = [&key, &text, &tags].iter().any(|field| field.lost_focus());
        let escape_unfocused =
            !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.focused().is_none());
        if (escape_from_field || escape_unfocused)
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            answer = Some(false);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let save = TextButton::new(ButtonKind::Primary, "Save")
                .enabled(is_complete)
                .show(ui, p)
                .on_disabled_hover_text("Enter both a name and what to remember");
            if save.clicked() {
                answer = Some(true);
            }
            if TextButton::new(ButtonKind::Secondary, "Cancel")
                .show(ui, p)
                .clicked()
            {
                answer = Some(false);
            }
        });
    });
    answer
}

fn show_category(ui: &mut Ui, p: &Palette, id: &str, draft: &mut ManagerMemoryDraft) {
    let width = ui_row(112.0).min((ui.available_width() * 0.45).max(80.0));
    let style = SelectStyle {
        width: Some(width),
        menu_width: ui_row(120.0),
        tooltip: "Category",
        ..Default::default()
    };
    let current = if draft.category.trim().is_empty() {
        "note".to_owned()
    } else {
        draft.category.clone()
    };
    select(ui, p, ("memory_category", id), &current, style, |ui| {
        for category in MEMORY_CATEGORIES {
            let row = MenuRow {
                label: category,
                selected: category == current,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                draft.category = category.to_owned();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::plugins::PluginListItem;
    use crate::protocol::AgentSnapshot;
    use crate::state::{ConnectionState, ExplorerTab};
    use crate::ui::explorer::show_right_explorer;
    use egui::{Pos2, Rect};

    fn entry(
        key: &str,
        value: &str,
        category: &str,
        created_at: &str,
        updated_at: &str,
    ) -> ManagerMemoryEntry {
        ManagerMemoryEntry {
            key: key.into(),
            value: value.into(),
            category: category.into(),
            tags: vec![],
            source: Some("user".into()),
            created_at: created_at.into(),
            updated_at: updated_at.into(),
        }
    }

    fn manager_memory_state()
    -> (egui::Context, AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (_ev_tx, ev_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle {
            cmd_tx: tx,
            event_rx: ev_rx,
        });
        state.connection = ConnectionState::Connected(Default::default());
        state.plugins.push(PluginListItem {
            id: crate::manager::PLUGIN.into(),
            name: Some("Hexu Manager".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        let mut mgr = AgentSnapshot::default();
        mgr.id = "mgr-1".into();
        mgr.title = Some("Jarvis".into());
        state
            .agents
            .insert("mgr-1".into(), crate::state::AgentEntry::from_snapshot(mgr, None));
        state.manager.agent_id = Some("mgr-1".into());
        state.selected_agent_id = Some("mgr-1".into());
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Memory;
        state.manager.memory.loaded = true;
        state.manager.memory.entries = vec![ManagerMemoryEntry {
            key: "sortie_profile".into(),
            value: "Always use the grok shell profile for heavy Rust compilation".into(),
            category: "sortie".into(),
            tags: vec!["sortie".into(), "rust".into()],
            source: Some("user".into()),
            created_at: "2026-12-30T00:00:00Z".into(),
            updated_at: "2026-12-30T00:00:00Z".into(),
        }];
        state.manager.memory_count = 1;
        (ctx, state, rx)
    }

    fn collect_texts(out: &egui::FullOutput) -> Vec<String> {
        out.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn click_text(
        ctx: &egui::Context,
        state: &mut AppState,
        screen: Rect,
        target: &str,
    ) {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, state),
        );
        let pos = out
            .shapes
            .iter()
            .rev()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == target => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("text {target:?} not found"));
        out.textures_delta.clear();

        for pressed in [true, false] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| show_right_explorer(ui, state),
            );
            out.textures_delta.clear();
        }
    }

    #[test]
    fn a_card_has_its_age_beside_the_name_and_the_dates_below_the_text() {
        let utc = jiff::tz::TimeZone::UTC;
        let now = "2026-12-31T10:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();

        let fresh = entry("fresh", "just saved", "note", "2026-12-31T09:59:40Z", "2026-12-31T09:59:40Z");
        let ts = card_timestamps_in_zone(&fresh, ManagerMemorySort::RecentlyUpdated, now, &utc);
        assert_eq!((ts.age.as_str(), ts.dates.as_str()), ("now", "Updated Dec 31 09:59"));
        assert_eq!(
            ts.tooltip,
            "Created: Dec 31, 2026 09:59:40 (+00:00)\nUpdated: Dec 31, 2026 09:59:40 (+00:00)"
        );

        // Updated entry from an earlier creation time shows both dates clearly.
        let edited = entry("edited", "updated fact", "workflow", "2026-12-30T08:15:00Z", "2026-12-31T09:48:00Z");
        let ts_upd = card_timestamps_in_zone(&edited, ManagerMemorySort::RecentlyUpdated, now, &utc);
        assert_eq!(ts_upd.age, "12m");
        assert_eq!(ts_upd.dates, "Updated Dec 31 09:48 · Created Dec 30 08:15");
        assert!(ts_upd.tooltip.contains("Created: Dec 30, 2026 08:15:00 (+00:00)"));
        assert!(ts_upd.tooltip.contains("Updated: Dec 31, 2026 09:48:00 (+00:00)"));

        // The time the list is sorted by comes first.
        let ts_cre = card_timestamps_in_zone(&edited, ManagerMemorySort::RecentlyCreated, now, &utc);
        assert_eq!(ts_cre.age, "1d");
        assert_eq!(ts_cre.dates, "Created Dec 30 08:15 · Updated Dec 31 09:48");

        // Previous year includes full 4-digit year.
        let old = entry("old", "legacy fact", "note", "2025-11-02T14:05:00Z", "2025-11-02T14:05:00Z");
        let ts_old = card_timestamps_in_zone(&old, ManagerMemorySort::RecentlyUpdated, now, &utc);
        assert_eq!(ts_old.dates, "Updated Nov 2, 2025 14:05");

        // Missing timestamps from older daemons degrade gracefully.
        let missing = entry("missing", "legacy daemon entry", "note", "", "");
        let ts_missing = card_timestamps_in_zone(&missing, ManagerMemorySort::RecentlyUpdated, now, &utc);
        assert_eq!((ts_missing.age.as_str(), ts_missing.dates.as_str()), ("", "No timestamp"));
        assert_eq!(ts_missing.tooltip, "Created: unavailable\nUpdated: unavailable");
    }

    #[test]
    fn filter_and_sort_support_all_orders_and_category_filter() {
        let entries = vec![
            entry(
                "zeta",
                "short",
                "workflow",
                "2026-12-28T10:00:00Z",
                "2026-12-30T10:00:00Z",
            ),
            entry(
                "Alpha",
                "much longer value with plenty of words for size sorting",
                "preference",
                "2026-12-31T08:00:00Z",
                "2026-12-31T08:00:00Z",
            ),
            entry(
                "beta",
                "medium text here",
                "preference",
                "2026-12-29T10:00:00Z",
                "2026-12-31T09:00:00Z",
            ),
            entry("nodate", "fallback", "sortie", "", ""),
            entry(
                "gamma",
                "tied update",
                "workflow",
                "2026-12-27T10:00:00Z",
                "2026-12-30T10:00:00Z",
            ),
        ];

        let keys = |sort, query: &str, cat: Option<&str>| -> Vec<&str> {
            filter_and_sort_indices(&entries, query, cat, sort)
                .into_iter()
                .map(|i| entries[i].key.as_str())
                .collect()
        };

        assert_eq!(
            keys(ManagerMemorySort::RecentlyUpdated, "", None),
            vec!["beta", "Alpha", "gamma", "zeta", "nodate"]
        );
        assert_eq!(
            keys(ManagerMemorySort::RecentlyCreated, "", None),
            vec!["Alpha", "beta", "zeta", "gamma", "nodate"]
        );
        assert_eq!(
            keys(ManagerMemorySort::OldestFirst, "", None),
            vec!["gamma", "zeta", "Alpha", "beta", "nodate"]
        );
        assert_eq!(
            keys(ManagerMemorySort::NameAsc, "", None),
            vec!["Alpha", "beta", "gamma", "nodate", "zeta"]
        );
        // Byte lengths: Alpha > beta > gamma > nodate (20) > zeta (17).
        assert_eq!(
            keys(ManagerMemorySort::LargestFirst, "", None),
            vec!["Alpha", "beta", "gamma", "nodate", "zeta"]
        );
        assert_eq!(
            keys(ManagerMemorySort::Category, "", None),
            vec!["beta", "Alpha", "nodate", "gamma", "zeta"]
        );

        // Category + text filter work together.
        assert_eq!(
            keys(ManagerMemorySort::NameAsc, "long", Some("preference")),
            vec!["Alpha"]
        );
        assert!(keys(ManagerMemorySort::NameAsc, "long", Some("workflow")).is_empty());
    }

    #[test]
    fn memory_viewer_renders_stats_entries_and_compress_button() {
        let (ctx, mut state, mut rx) = manager_memory_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        let texts = collect_texts(&out);
        out.textures_delta.clear();

        assert!(texts.iter().any(|t| t == "Filter memories"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Recently updated"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "All categories"), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("1 fact")), "{texts:?}");
        assert!(texts.iter().any(|t| t == "sortie_profile"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| t.contains("grok shell profile for heavy Rust compilation")),
            "{texts:?}"
        );

        // Clicking Compress dispatches the compression prompt straight to the Manager agent.
        click_text(&ctx, &mut state, screen, "Compress");
        let mut sent = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            sent.push(cmd);
        }
        assert!(
            sent.iter().any(|c| matches!(
                c,
                UiCommand::SendMessage { agent_id, text, .. }
                    if agent_id == "mgr-1" && text.contains("without losing meaning; keep all technical details, keys, categories, and tags")
            )),
            "expected Compress click to send prompt to Manager, got {sent:?}"
        );
    }

    #[test]
    fn memory_viewer_shows_clear_filters_and_resets_when_empty() {
        let (ctx, mut state, _rx) = manager_memory_state();
        state.manager.memory.entries.push(entry(
            "theme_pref",
            "Prefer dark theme",
            "preference",
            "2026-12-29T08:00:00Z",
            "2026-12-30T08:00:00Z",
        ));
        state.manager.memory.filter = "nonexistent".into();
        state.manager.memory.category_filter = Some("sortie".into());
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        assert!(
            texts
                .iter()
                .any(|t| t == "No facts match the filter in this category"),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t == "Clear filters"), "{texts:?}");

        click_text(&ctx, &mut state, screen, "Clear filters");
        assert!(state.manager.memory.filter.is_empty());
        assert!(state.manager.memory.category_filter.is_none());
    }

    #[test]
    fn memory_viewer_tracks_partial_filtered_summary_and_narrow_layout() {
        let (ctx, mut state, _rx) = manager_memory_state();
        state.manager.memory.entries.push(entry(
            "theme_pref",
            "Prefer dark theme",
            "preference",
            "2026-12-29T08:00:00Z",
            "2026-12-30T08:00:00Z",
        ));
        state.manager.memory.category_filter = Some("preference".into());
        state.right_explorer_width = 310.0;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 640.0));

        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            out = ctx.run_ui(input, |ui| show_right_explorer(ui, &mut state));
            out.textures_delta.clear();
        }
        let texts: Vec<(&str, Rect)> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                    Some((t.galley.text(), t.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|(t, _)| t.starts_with("1 of 2 facts")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|(t, _)| *t == "theme_pref"),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|(t, _)| *t == "sortie_profile"),
            "{texts:?}"
        );
        assert!(
            texts.iter().all(|(_, rect)| rect.right() <= screen.right() + 1.0),
            "{texts:?}"
        );
    }

    #[test]
    fn escape_leaves_the_form_and_ctrl_enter_saves_it() {
        use crate::ui::tests::{key_press, press_with, run_pass};
        let (ctx, mut state, _rx) = manager_memory_state();
        let entry = state.manager.memory.entries[0].clone();
        for (key, saves) in [(Key::Escape, false), (Key::Enter, true)] {
            state.manager.memory.edit_draft = ManagerMemoryDraft::from_entry(&entry);
            state.manager.memory.editing_key = Some(entry.key.clone());
            state.focus_composer = false;
            ctx.data_mut(|d| d.insert_temp(focus_id(), ()));
            for _ in 0..3 {
                run_pass(&ctx, &mut state, Vec::new());
            }
            assert!(ctx.text_edit_focused(), "the cursor starts in the text");
            let press = if saves { press_with(key, Modifiers::COMMAND) } else { key_press(key) };
            run_pass(&ctx, &mut state, press);
            assert!(state.manager.memory.editing_key.is_none(), "{key:?}");
            assert_eq!(state.manager.memory.has_pending_writes(), saves);
        }
    }

    #[test]
    fn escape_keeps_a_fact_before_it_stops_the_agent() {
        use crate::ui::tests::{key_press, run_pass};
        let (ctx, mut state, mut commands) = manager_memory_state();
        state.agents.get_mut("mgr-1").unwrap().snapshot.status = "running".into();
        state.focus_composer = false;
        state.manager.memory.confirm_delete_key = Some("sortie_profile".into());
        run_pass(&ctx, &mut state, Vec::new());
        let mut stops = || {
            std::iter::from_fn(|| commands.try_recv().ok())
                .filter(|command| matches!(command, UiCommand::CancelAgent { .. }))
                .count()
        };
        run_pass(&ctx, &mut state, key_press(Key::Escape));
        assert_eq!((state.manager.memory.confirm_delete_key.as_deref(), stops()), (None, 0));
        assert_eq!(state.manager.memory.entries.len(), 1);
        for _ in 0..2 {
            run_pass(&ctx, &mut state, Vec::new());
        }
        run_pass(&ctx, &mut state, key_press(Key::Escape));
        assert_eq!(stops(), 1);
    }

    #[test]
    fn a_long_name_leaves_room_for_the_age_and_the_buttons() {
        let (ctx, mut state, _rx) = manager_memory_state();
        let entry = &mut state.manager.memory.entries[0];
        entry.key = "orbit/ci_runner_labels_for_the_nightly_websocket_soak_test".into();
        entry.value =
            "The nightly soak test needs the runners with the label for large machines".into();
        let key = entry.key.clone();
        let expected_stamp = card_timestamps(
            &state.manager.memory.entries[0],
            state.manager.memory.sort,
            state.frame_now_secs,
        )
        .age;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            out = ctx.run_ui(input, |ui| show_right_explorer(ui, &mut state));
            out.textures_delta.clear();
        }
        let texts: Vec<(&str, Rect)> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => {
                    Some((t.galley.text(), t.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        let at = texts.iter().position(|(text, _)| *text == key).expect("the name");
        let age = texts
            .iter()
            .find(|(text, _)| *text == expected_stamp)
            .expect("the timestamp")
            .1;
        assert!(texts[at].1.right() < age.left(), "{:?} and {age:?}", texts[at].1);
        assert!(texts.iter().all(|(_, rect)| rect.right() < screen.right()), "{texts:?}");
    }

    #[test]
    fn memory_viewer_inline_edit_and_delete_confirmation_work() {
        let (ctx, mut state, mut rx) = manager_memory_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));

        // Open inline edit for sortie_profile and render editor.
        state.manager.memory.editing_key = Some("sortie_profile".into());
        state.manager.memory.edit_draft =
            ManagerMemoryDraft::from_entry(&state.manager.memory.entries[0]);
        state.manager.memory.edit_draft.value = "Use grok shell for Rust builds".into();

        click_text(&ctx, &mut state, screen, "Save");
        assert!(state.manager.memory.editing_key.is_none());
        assert_eq!(
            state.manager.memory.entries[0].value,
            "Use grok shell for Rust builds"
        );
        let mut remembered = false;
        while let Ok(cmd) = rx.try_recv() {
            if let UiCommand::PluginCall { method, .. } = cmd
                && method == "manager.memory.remember"
            {
                remembered = true;
            }
        }
        assert!(remembered, "expected manager.memory.remember RPC call");

        // Trigger confirm_removal flow and confirm deletion.
        state.manager.memory.confirm_delete_key = Some("sortie_profile".into());
        click_text(&ctx, &mut state, screen, "Delete");
        assert!(state.manager.memory.entries.is_empty());
    }

    #[test]
    fn memory_viewer_sort_and_category_selectors_update_state() {
        let (ctx, mut state, _rx) = manager_memory_state();
        state.manager.memory.entries.push(entry(
            "theme_pref",
            "Prefer dark theme",
            "preference",
            "2026-12-29T08:00:00Z",
            "2026-12-31T08:00:00Z",
        ));
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));

        // Open Sort selector and pick Name (A-Z).
        click_text(&ctx, &mut state, screen, "Recently updated");
        click_text(&ctx, &mut state, screen, "Name (A-Z)");
        assert_eq!(state.manager.memory.sort, ManagerMemorySort::NameAsc);

        // Open Category selector and pick preference.
        click_text(&ctx, &mut state, screen, "All categories");
        click_text(&ctx, &mut state, screen, "preference");
        assert_eq!(state.manager.memory.category_filter.as_deref(), Some("preference"));
    }

    #[test]
    fn memory_list_cache_hits_and_invalidates_on_input_changes() {
        let mut entries = vec![
            entry("alpha", "First fact", "preference", "2026-12-30T00:00:00Z", "2026-12-30T00:00:00Z"),
            entry("beta", "Second fact", "workflow", "2026-12-31T00:00:00Z", "2026-12-31T00:00:00Z"),
        ];
        let counts = || MEMORY_VIEW_CACHE.with(|c| (c.borrow().rebuilds, c.borrow().hits));

        let (r0, h0) = counts();
        let first = cached_memory_view(&entries, "", None, ManagerMemorySort::RecentlyUpdated);
        let second = cached_memory_view(&entries, "", None, ManagerMemorySort::RecentlyUpdated);
        assert!(Arc::ptr_eq(&first, &second));
        let (r1, h1) = counts();
        assert_eq!(r1 - r0, 1, "first call should build once");
        assert_eq!(h1 - h0, 1, "second identical call should hit cache");

        // Changing query, category, sort, or entry content invalidates cleanly.
        let filtered = cached_memory_view(&entries, "alpha", None, ManagerMemorySort::RecentlyUpdated);
        assert_eq!(filtered.shown_indices, vec![0]);
        let cat = cached_memory_view(&entries, "", Some("workflow"), ManagerMemorySort::RecentlyUpdated);
        assert_eq!(cat.shown_indices, vec![1]);
        let sorted = cached_memory_view(&entries, "", None, ManagerMemorySort::NameAsc);
        assert_eq!(sorted.shown_indices, vec![0, 1]);

        entries[0].value = "Updated first fact".into();
        let updated = cached_memory_view(&entries, "", None, ManagerMemorySort::RecentlyUpdated);
        assert!(!Arc::ptr_eq(&first, &updated));
    }

    #[test]
    fn memory_tab_virtualizes_large_fact_list_to_visible_cards() {
        let (ctx, mut state, _rx) = manager_memory_state();
        state.manager.memory.entries = (0..500)
            .map(|i| {
                entry(
                    &format!("fact_{i:04}"),
                    &format!("Detailed memory entry number {i} for virtualization testing."),
                    "note",
                    "2026-12-30T00:00:00Z",
                    "2026-12-30T00:00:00Z",
                )
            })
            .collect();
        state.manager.memory_count = 500;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        let painted = texts.iter().filter(|t| t.starts_with("fact_")).count();
        assert!(
            painted > 0 && painted < 25,
            "expected viewport culling to paint only visible memory cards, got {painted}"
        );
    }

    #[test]
    fn memory_card_height_cache_hits_and_invalidates_on_font_size_change() {
        let (ctx, mut state, _rx) = manager_memory_state();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));
        let run = |state: &mut AppState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| show_right_explorer(ui, state),
            );
            out.textures_delta.clear();
        };
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
        run(&mut state);
        let hits_before = MEMORY_CARD_HEIGHTS.with(|c| c.borrow().hits);
        run(&mut state);
        let hits_after = MEMORY_CARD_HEIGHTS.with(|c| c.borrow().hits);
        assert!(hits_after > hits_before, "second frame should hit cached card heights");

        // Shrinking UI font below default changes ui_px without changing ui_row; cache must invalidate.
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE - 2.0);
        let misses_before = MEMORY_CARD_HEIGHTS.with(|c| c.borrow().misses);
        run(&mut state);
        let misses_after = MEMORY_CARD_HEIGHTS.with(|c| c.borrow().misses);
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
        assert!(misses_after > misses_before, "shrinking font size must invalidate card height cache");
    }

    #[test]
    fn memory_tab_when_manager_disabled_offers_plugin_settings_shortcut() {
        let (ctx, mut state, _rx) = manager_memory_state();
        state.plugins.clear();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show_right_explorer(ui, &mut state),
        );
        let texts = collect_texts(&out);
        out.textures_delta.clear();
        assert!(texts.iter().any(|t| t == "The Manager is off"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Plugin settings"), "{texts:?}");

        click_text(&ctx, &mut state, screen, "Plugin settings");
        assert_eq!(state.active_view, crate::state::ActiveView::Settings);
    }
}
