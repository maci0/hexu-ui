//! Lists the sessions that agent CLIs kept on the daemon's host, to go on with them in Hexu.

pub(super) mod live;
use crate::display::{plural, provider_name, provider_name_cow, relative_time};
use crate::icons::Icon;
use crate::session_import::{Job, Session, SessionImport, Status};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::plugins::{PAGE_WIDTH, list_card};
use crate::ui::settings::open_agents_section;
use crate::ui::timeline::show_unconnected;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, ScrollKey, TextButton, Tone, cached_no_wrap_galley, checkbox, empty_state,
    icon_line, key_hints, lines_tooltip, loading_row, muted, notice, page, page_header,
    paint_cached_text, paint_checkbox, paint_focus_ring, paint_hairline, paint_hover, paint_icon, paint_meter,
    paint_path, paint_provider, paint_selection, paint_spinner, paint_truncated_text, row_galley_top,
    scroll_into_view, search_field, segmented_control, selected_fill, tooltip, truncated_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Modifiers, Pos2, Rect, Role, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use std::sync::Arc;

const ROW_HEIGHT: f32 = 58.0;
const PAD: f32 = 14.0;
/// Where the text of a row begins, after its checkbox and the mark of its provider.
const TEXT_LEFT: f32 = 68.0;
/// The width of "Import", the widest usual button.
const BUTTON_WIDTH: f32 = 65.0;
/// The width of a message that a long path leaves free.
const PREVIEW_LEAST: f32 = 140.0;
/// Unreadable providers that are named. More are counted.
const NAMED_FAILURES: usize = 3;

/// What a click or a key asks for.
enum Action {
    Import(Vec<Arc<Session>>),
    Open(String),
    Refresh,
    Settings,
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    state.session_import.with_temporary = state.config.import_temporary;
    state.follow_session_import(ui.ctx());
    state.scan_live(false);
    // Put back below. Nothing in between answers a request.
    let mut import = std::mem::take(&mut state.session_import);
    import.arrange();
    let is_connected = matches!(state.connection, ConnectionState::Connected(_));
    let (mut action, moved) = take_keys(ui, state, &mut import, is_connected);
    if let Some(picked) = show_bar(ui, &p, &mut import, is_connected) {
        action = Some(picked);
    }
    page(ui, "session_import", PAGE_WIDTH, |ui| {
        let subtitle = if import.review {
            "Review up to 5,000 records per provider. Only ready and partial sessions can be imported."
        } else {
            "Resume a recent conversation or scan older CLI history."
        };
        page_header(ui, &p, "Import sessions", subtitle, |ui| {
            ui.add_enabled_ui(is_connected, |ui| {
                let refresh = TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw);
                let refresh = if is_connected && import.is_loading() { refresh.busy() } else { refresh };
                if refresh.show(ui, &p).clicked() {
                    state.scan_live(true);
                    action = Some(Action::Refresh);
                }
            });
        });
        if !is_connected && import.rows().is_empty() {
            show_unconnected(ui, state, &p);
            return;
        }
        live::show(ui, &p, state, false);
        show_filters(ui, state, &p, &mut import);
        show_failures(ui, state, &p, &import);
        show_review(ui, &p, &mut import);
        show_outcomes(ui, &p, &mut import);
        // The filters may have changed.
        import.arrange();
        if import.rows().is_empty() {
            if show_nothing(ui, state, &p, &import) {
                action = Some(Action::Settings);
            }
            return;
        }
        if let Some(picked) = show_rows(ui, state, &p, &mut import, is_connected, moved) {
            action = Some(picked);
        }
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if import.has_more() {
                let more = TextButton::new(ButtonKind::Secondary, "Show older sessions");
                let more = if import.is_loading() { more.busy() } else { more };
                if more.show(ui, &p).clicked() && !import.is_loading() {
                    import.show_more();
                    ui.ctx().request_repaint();
                }
            }
            key_hints(ui, &p, &[("↑↓", "select"), ("Space", "tick"), ("Enter", "import")]);
        });
        if !import.review && let Some(text) = already_imported(&import) {
            ui.add_space(8.0);
            ui.add(egui::Label::new(muted(&p, text)).wrap());
        }
    });
    if import.with_temporary != state.config.import_temporary {
        state.config.import_temporary = import.with_temporary;
        state.config.save();
    }
    state.session_import = import;
    match action {
        Some(Action::Import(sessions)) => state.import_sessions(sessions),
        Some(Action::Open(id)) if state.agents.contains_key(&id) => state.select_agent(id),
        Some(Action::Open(_)) => state.show_toast(Toast::warning("This agent is no longer available")),
        Some(Action::Refresh) => state.session_import.refresh(),
        Some(Action::Settings) => {
            open_agents_section();
            state.active_view = ActiveView::Settings;
        }
        None => return,
    }
    ui.ctx().request_repaint();
}

/// A button that opens the page, for places where a user looks for a conversation.
pub fn entrance(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let button = TextButton::new(ButtonKind::Ghost, "Import a session").icon(Icon::Import);
    if button.show(ui, p).clicked() {
        state.open_view(ActiveView::ImportSessions);
    }
}

/// The arrows move through the rows, Space ticks one, and Enter imports what is ticked, or else the
/// row that the arrows are at. Returns also whether the arrows moved.
fn take_keys(ui: &Ui, state: &AppState, import: &mut SessionImport, is_connected: bool) -> (Option<Action>, bool) {
    let ctx = ui.ctx();
    let focused = ctx.memory(|m| m.focused());
    let is_searching = focused.is_some() && focused == import.search_field;
    let is_covered = state.command_center.open
        || state.is_asking()
        || ctx.memory(|m| m.top_modal_layer().is_some());
    // A focused button takes the keys itself.
    if is_covered || (focused.is_some() && !is_searching) || import.rows().is_empty() {
        return (None, false);
    }
    let mut by = ScrollKey::take_line(ctx).unwrap_or_default();
    let (mut enter, mut space) = (false, false);
    ui.input_mut(|i| {
        if is_searching {
            for (key, step) in [(Key::ArrowDown, 1.0), (Key::ArrowUp, -1.0)] {
                if i.consume_key(Modifiers::NONE, key) {
                    by = step;
                }
            }
        }
        // A key held down must not import the next one too.
        let is_fresh = i.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key: Key::Enter | Key::Space, pressed: true, repeat: false, .. })
        });
        enter = i.consume_key(Modifiers::NONE, Key::Enter) && is_fresh;
        space = !is_searching && i.consume_key(Modifiers::NONE, Key::Space) && is_fresh;
    });
    let last = import.rows().len() - 1;
    if by != 0.0 {
        import.cursor = Some(match import.cursor {
            Some(at) if by < 0.0 => at.saturating_sub(1),
            Some(at) => (at + 1).min(last),
            None => 0,
        });
    }
    let chosen = import.cursor.and_then(|at| import.rows().get(at)).cloned();
    if space && let Some(session) = &chosen {
        import.toggle(session);
    }
    let action = (enter && is_connected).then(|| {
        if !import.ticked.is_empty() {
            return Some(Action::Import(import.ticked.clone()));
        }
        chosen.and_then(|session| start(import, &session))
    });
    (action.flatten(), by != 0.0)
}

/// What the button of a row does.
fn start(import: &SessionImport, session: &Arc<Session>) -> Option<Action> {
    match import.job(session) {
        None | Some(Job::Failed(_)) => import.selectable(session).then(|| Action::Import(vec![session.clone()])),
        Some(Job::Done { agent_id, .. }) => Some(Action::Open(agent_id.clone())),
        Some(Job::Waiting | Job::Running) => None,
    }
}

/// What is ticked, or how far an import is. Stays at the lower edge while the list scrolls.
fn show_bar(ui: &mut Ui, p: &Palette, import: &mut SessionImport, is_connected: bool) -> Option<Action> {
    let batch = import.batch;
    let is_over = batch.done + batch.failed + batch.skipped > 0 && batch.total > 1;
    if import.ticked.is_empty() && !import.is_importing() && !is_over {
        return None;
    }
    let mut action = None;
    let frame = egui::Frame::new().fill(p.surface1).inner_margin(egui::Margin::symmetric(24, 10));
    egui::Panel::bottom("session_import_bar").frame(frame).show_separator_line(true).show(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            ui.spacing_mut().item_spacing.x = 8.0;
            let ticked = import.ticked.len();
            let text = if import.is_importing() {
                if import.has_waiting() && TextButton::new(ButtonKind::Secondary, "Cancel remaining").show(ui, p).clicked() {
                    import.stop();
                }
                let at = (batch.done + batch.failed + 1).min(batch.total);
                format!("Importing {at} of {}", batch.total)
            } else if ticked > 0 {
                let label = format!("Import {}", plural(ticked, "session"));
                let button = TextButton::new(ButtonKind::Primary, &label).icon(Icon::Import);
                if ui.add_enabled_ui(is_connected, |ui| button.show(ui, p).clicked()).inner {
                    action = Some(Action::Import(import.ticked.clone()));
                }
                if TextButton::new(ButtonKind::Ghost, "Clear").show(ui, p).clicked() {
                    import.clear_selection();
                }
                format!("{ticked} ticked")
            } else {
                if IconButton::new(Icon::X, "Dismiss").small().show(ui, p).clicked() {
                    import.batch = Default::default();
                    import.outcomes.clear();
                    import.details = false;
                }
                format!("Imported {} · Skipped {} · Failed {}", batch.done, batch.skipped, batch.failed)
            };
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if import.is_importing() {
                    let completed = batch.done + batch.failed + batch.skipped;
                    let fraction = completed as f32 / batch.total.max(1) as f32;
                    let width = (ui.available_width() * 0.35).clamp(32.0, 180.0);
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ui_row(7.0)), Sense::hover());
                    paint_meter(ui, p, rect, fraction, p.accent);
                    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{completed} of {} complete", batch.total)));
                }
                ui.add(egui::Label::new(muted(p, text).color(p.foreground)).truncate());
            });
        });
    });
    action
}

fn show_filters(ui: &mut Ui, state: &AppState, p: &Palette, import: &mut SessionImport) {
    let has_folder = state.selected_workspace_id.is_some() && state.selected_directory().is_some();
    let width = ui.available_width();
    let search = |ui: &mut Ui, import: &mut SessionImport| {
        let hint = "Search titles, messages and folders";
        let field = search_field(ui, p, "session_import_search", &mut import.query, hint, ui.available_width());
        import.search_field = Some(field.id);
        if field.changed() {
            import.typed();
        }
    };
    let scope = |ui: &mut Ui, import: &mut SessionImport| {
        let choices = [(false, "All folders"), (true, "This workspace")];
        if let Some(only_here) = segmented_control(ui, p, &choices, import.only_here) {
            import.only_here = only_here;
            if only_here {
                import.review = false;
                import.filters = Default::default();
            }
            import.cursor = None;
        }
    };
    if !has_folder {
        import.only_here = false;
        search(ui, import);
    } else if width >= ui_row(480.0) {
        let row = Vec2::new(width, ui_row(CONTROL_HEIGHT));
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            scope(ui, import);
            search(ui, import);
        });
    } else {
        search(ui, import);
        ui.add_space(8.0);
        scope(ui, import);
    }
    ui.add_space(10.0);
    // One provider needs no choice, unless it is the chosen one and has to be let go.
    let has_choice = import.counts().len() > 1 || import.provider.is_some();
    let has_temporary = import.temporary() > 0 && !import.only_here;
    if !has_choice && !has_temporary {
        return;
    }
    let mut chosen = import.provider.clone();
    let mut with_temporary = import.with_temporary;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        let all = import.counts().iter().map(|(_, count)| count).sum();
        if has_choice && chip(ui, p, None, "All", all, chosen.is_none()) {
            chosen = None;
        }
        // One that the search does not find any more stays as long as it is chosen.
        let gone = import.provider.iter().filter(|only| import.counts().iter().all(|(id, _)| id != *only));
        let counts = import.counts().iter().map(|(id, count)| (id, *count)).chain(gone.map(|id| (id, 0)));
        for (id, count) in counts.filter(|_| has_choice) {
            let is_chosen = import.provider.as_ref() == Some(id);
            if chip(ui, p, Some(id), &provider_name_cow(&state.providers, id), count, is_chosen) {
                chosen = (!is_chosen).then(|| id.clone());
            }
        }
        if has_temporary {
            let label = "Temporary folders";
            let text = cached_no_wrap_galley(ui.painter(), label, ui_font(Weight::Regular, 13.0), p.foreground);
            if ui.available_width() < text.size().x + 60.0 {
                ui.end_row();
            } else {
                ui.add_space(6.0);
            }
            checkbox(ui, p, &mut with_temporary, label);
            ui.label(muted(p, &import.temporary().to_string()));
        }
    });
    if chosen != import.provider {
        import.provider = chosen;
        import.cursor = None;
    }
    if with_temporary != import.with_temporary {
        import.with_temporary = with_temporary;
        import.cursor = None;
    }
    ui.add_space(10.0);
}

fn show_review(ui: &mut Ui, p: &Palette, import: &mut SessionImport) {
    let before = import.filters;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        if import.can_review && !import.only_here {
            let label = if import.review { "Recent sessions" } else { "Scan history" };
            if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                import.review = !import.review;
                import.filters = Default::default();
                import.cursor = None;
                import.clear_selection();
                import.refresh();
                ui.ctx().request_repaint();
            }
        }
        if let Some(days) = segmented_control(ui, p, &[(0, "All time"), (7, "7d"), (30, "30d")], import.filters.days) {
            import.filters.days = days;
        }
        checkbox(ui, p, &mut import.filters.by_folder, "Group by folder");
        if import.review {
            checkbox(ui, p, &mut import.filters.hide_tiny, "Hide empty / tiny");
        }
    });
    ui.add_space(6.0);
    import.arrange();
    let counts = import.totals;
    if import.review || counts.skipped + counts.partial + counts.missing > 0 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            let total = counts.ready + counts.imported + counts.missing + counts.partial + counts.skipped;
            for (status, count) in [
                (Status::All, total),
                (Status::Ready, counts.ready),
                (Status::Partial, counts.partial),
                (Status::Imported, counts.imported),
                (Status::Missing, counts.missing),
                (Status::Skipped, counts.skipped),
            ] {
                let chosen = import.filters.status == status;
                if (count > 0 || chosen || status == Status::All)
                    && chip(ui, p, None, status.label(), count, chosen)
                {
                    import.filters.status = if chosen { Status::All } else { status };
                }
            }
        });
        ui.add_space(6.0);
    }
    if before != import.filters {
        import.cursor = None;
        import.arrange();
    }
    if !import.rows().is_empty() {
        ui.horizontal_wrapped(|ui| {
            if TextButton::new(ButtonKind::Ghost, "Select all matching").show(ui, p).clicked() {
                import.select_matching(false);
            }
            if import.cursor.is_some() && TextButton::new(ButtonKind::Ghost, "Select folder").show(ui, p).clicked() {
                import.select_matching(true);
            }
            if import.is_loading() {
                loading_row(ui, p, "Scanning…");
            } else {
                ui.label(muted(p, &plural(import.rows().len(), "session")));
            }
        });
        ui.add_space(4.0);
    }
}

fn show_outcomes(ui: &mut Ui, p: &Palette, import: &mut SessionImport) {
    let batch = import.batch;
    if import.is_importing() || import.outcomes.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let summary = format!("Imported {} · Skipped {} · Failed {}", batch.done, batch.skipped, batch.failed);
        ui.label(muted(p, &summary));
        let label = if import.details { "Hide details" } else { "View details" };
        if TextButton::new(ButtonKind::Ghost, label).show(ui, p).clicked() {
            import.details = !import.details;
        }
    });
    if import.details {
        egui::ScrollArea::vertical().max_height(ui_row(114.0)).show_rows(
            ui, ui_row(22.0), import.outcomes.len(), |ui, visible| {
                for outcome in &import.outcomes[visible] {
                    let resp = ui.add(egui::Label::new(muted(p, outcome)).truncate());
                    tooltip(resp, p, outcome, None);
                }
            },
        );
    }
    ui.add_space(6.0);
}

fn chip(ui: &mut Ui, p: &Palette, provider: Option<&str>, name: &str, count: usize, is_chosen: bool) -> bool {
    let font = ui_font(Weight::Medium, 12.0);
    let (on_page, p) = (p, &p.in_row(is_chosen));
    let color = if is_chosen { p.foreground } else { p.foreground_muted };
    let name_galley = cached_no_wrap_galley(ui.painter(), name, font, color);
    let text = count.to_string();
    let count_galley = cached_no_wrap_galley(ui.painter(), &text, ui_font(Weight::Regular, 12.0), p.foreground_muted);
    let mark = if provider.is_some() { 20.0 } else { 0.0 };
    let width = 10.0 + mark + name_galley.size().x + 6.0 + count_galley.size().x + 10.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width.ceil(), ui_row(26.0)), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::render_cache::record_widget(&response);
    let radius_px = if on_page.win2k || on_page.macos9 || on_page.nextstep {
        0
    } else if on_page.winxp {
        4
    } else {
        6
    };
    let radius = CornerRadius::same(radius_px);
    if is_chosen {
        paint_selection(ui.painter(), on_page, rect, radius_px, selected_fill(on_page));
    } else {
        paint_hover(ui, on_page, response.id, rect, radius, response.hovered() || response.has_focus());
    }
    let edge = if response.has_focus() {
        on_page.border_focus
    } else if is_chosen {
        on_page.border_accent
    } else {
        on_page.border
    };
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, edge), StrokeKind::Inside);
    paint_focus_ring(ui, on_page, rect, &response);
    if let Some(provider) = provider {
        paint_provider(ui, p, provider, Pos2::new(rect.left() + 17.0, rect.center().y), 14.0);
    }
    let mut at = rect.left() + 10.0 + mark;
    for galley in [name_galley, count_galley] {
        let top = row_galley_top(ui.painter(), rect.center().y, &galley);
        let width = galley.size().x;
        ui.painter().galley(Pos2::new(at, top), galley, color);
        at += width + 6.0;
    }
    response.widget_info(|| {
        WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), is_chosen, format!("{name}, {}", plural(count, "session")))
    });
    response.clicked()
}

/// Names the providers that could not be read.
fn show_failures(ui: &mut Ui, state: &AppState, p: &Palette, import: &SessionImport) {
    let count = import.failures().count();
    if count == 0 {
        return;
    }
    for (provider, reason) in import.failures().take(NAMED_FAILURES) {
        let name = provider_name(&state.providers, provider);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &format!("Could not read the sessions of {name}: {reason}"));
        ui.add_space(6.0);
    }
    if count > NAMED_FAILURES {
        let more = format!("{} could not be read either.", plural(count - NAMED_FAILURES, "more provider"));
        icon_line(ui, p, Icon::TriangleAlert, Tone::Warning.color(p), &more);
        ui.add_space(6.0);
    }
    ui.add_space(6.0);
}

fn already_imported(import: &SessionImport) -> Option<String> {
    let count = import.in_paseo();
    let (verb, them) = if count == 1 { ("is", "it is") } else { ("are", "they are") };
    (count > 0).then(|| format!("{} {verb} already imported, so {them} not listed.", plural(count, "session")))
}

/// Says why no session is listed. Returns whether to open the settings.
fn show_nothing(ui: &mut Ui, state: &AppState, p: &Palette, import: &SessionImport) -> bool {
    if state.providers.iter().all(|provider| provider.enabled == Some(false)) {
        let settings = TextButton::new(ButtonKind::Secondary, "Open settings");
        let detail = "Turn on the agents whose sessions you want to import.";
        return empty_state(ui, p, Icon::Import, "No agent is turned on", detail, Some(settings));
    }
    if import.is_loading() {
        ui.add_space(72.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
        paint_spinner(ui.painter(), rect.center(), 8.0, p.foreground_muted, state.anim_time());
        ui.add_space(8.0);
        ui.vertical_centered(|ui| ui.label(muted(p, "Looking through the sessions of your agents…")));
        return false;
    }
    let already = already_imported(import);
    let (title, detail) = if import.hides_temporary() && import.temporary() > 0 && import.provider.is_none() {
        ("Only sessions in temporary folders", "Tick the box above to list them.")
    } else if !import.query.trim().is_empty() || import.provider.is_some() || import.filters != Default::default() {
        ("No matching sessions", "Try all statuses, all providers or a wider date range.")
    } else if import.only_here {
        ("No sessions of this workspace", already.as_deref().unwrap_or("Sessions of other folders are under All folders."))
    } else if import.failures().next().is_some() {
        ("No sessions found", "Some agents could not be read.")
    } else {
        ("Nothing to import", already.as_deref().unwrap_or("Sessions of Claude Code, Codex and other agents come here."))
    };
    empty_state(ui, p, Icon::Import, title, detail, None);
    false
}

/// Lays out the rows in view only.
fn show_rows(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    import: &mut SessionImport,
    is_connected: bool,
    moved: bool,
) -> Option<Action> {
    let mut action = None;
    let mut toggled = None;
    list_card(ui, p, |ui| {
        let height = ui_row(ROW_HEIGHT).round();
        let count = import.rows().len();
        let size = Vec2::new(ui.available_width(), height * count as f32);
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());
        let place = |at: usize| {
            Rect::from_min_size(all.min + Vec2::new(0.0, height * at as f32), Vec2::new(all.width(), height))
        };
        if moved && let Some(at) = import.cursor {
            scroll_into_view(ui, place(at));
        }
        let view = ui.clip_rect();
        let row_at = |y: f32| ((y - all.top()) / height).max(0.0) as usize;
        for at in row_at(view.top())..count.min(row_at(view.bottom()) + 1) {
            let session = &import.rows()[at];
            let rect = place(at);
            if at > 0 {
                paint_hairline(ui, p, Rect::from_min_size(rect.min, Vec2::new(rect.width(), 1.0)));
            }
            let (clicked, started) = show_row(ui, state, p, import, session, rect, is_connected, import.cursor == Some(at));
            if clicked {
                toggled = Some((at, session.clone()));
            }
            if started {
                action = start(import, session);
            }
        }
    });
    if let Some((at, session)) = toggled {
        import.toggle(&session);
        import.cursor = Some(at);
    }
    action
}

/// Returns whether the row was clicked, and whether its button was.
#[allow(clippy::too_many_arguments)]
fn show_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    import: &SessionImport,
    session: &Arc<Session>,
    rect: Rect,
    is_connected: bool,
    is_current: bool,
) -> (bool, bool) {
    let id = ui.scope_id().with(("session", &session.key));
    let job = import.job(session);
    let is_ticked = import.is_ticked(session);
    let can_tick = import.selectable(session);
    let status = import.status(session);
    let mut response = ui.interact(rect, id, Sense::click());
    if can_tick {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    crate::render_cache::record_widget(&response);
    let inner = rect.shrink2(Vec2::new(1.0, 1.0));
    let radius_px = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        7
    };
    let radius = CornerRadius::same(radius_px);
    if is_ticked {
        paint_selection(ui.painter(), p, inner, radius_px, selected_fill(p));
    } else {
        paint_hover(ui, p, response.id, inner, radius, response.hovered());
    }
    if is_current || response.has_focus() {
        ui.painter().rect_stroke(inner, radius, Stroke::new(1.0, p.border_focus), StrokeKind::Inside);
    }
    let row_bg = if is_ticked { p.surface1.blend(selected_fill(p)) } else { p.surface1 };
    let p = &p.in_row_on(is_ticked, row_bg);
    let middle = rect.center().y;
    let mark = Pos2::new(rect.left() + PAD + 7.0, middle);
    match job {
        Some(Job::Done { .. }) => paint_icon(ui, Icon::Check, mark, 14.0, p.status_text(p.status_success, row_bg)),
        Some(Job::Running) => paint_spinner(ui.painter(), mark, 5.5, p.foreground_muted, state.anim_time()),
        Some(Job::Waiting) => paint_icon(ui, Icon::Clock, mark, 14.0, p.foreground_extra_muted),
        None | Some(Job::Failed(_)) if !can_tick => {
            let (icon, color) = if status == Status::Imported {
                (Icon::Check, p.status_text(p.status_success, row_bg))
            } else {
                (Icon::TriangleAlert, p.status_text(p.status_warning, row_bg))
            };
            paint_icon(ui, icon, mark, 14.0, color)
        }
        None | Some(Job::Failed(_)) => paint_checkbox(ui, p, mark, is_ticked),
    }
    paint_provider(ui, p, &session.provider, Pos2::new(rect.left() + 48.0, middle), 18.0);

    let slot = Rect::from_min_max(Pos2::new(rect.center().x, rect.top()), rect.max - Vec2::new(PAD, 0.0));
    let mut slot = ui.new_child(UiBuilder::new().id_salt(id).max_rect(slot).layout(Layout::right_to_left(Align::Center)));
    let started = match job {
        Some(Job::Waiting) => {
            slot.label(muted(p, "Waiting"));
            false
        }
        Some(Job::Running) => {
            slot.label(muted(p, "Importing"));
            false
        }
        Some(Job::Done { .. }) => TextButton::new(ButtonKind::Secondary, "Open").show(&mut slot, p).clicked(),
        None | Some(Job::Failed(_)) if !can_tick => {
            slot.label(muted(p, status.label()));
            false
        }
        None | Some(Job::Failed(_)) => {
            let label = if job.is_some() { "Try again" } else { "Import" };
            let button = TextButton::new(ButtonKind::Secondary, label);
            slot.add_enabled_ui(is_connected, |ui| button.show(ui, p).clicked()).inner
        }
    };
    // The times stay in line when "Import" becomes "Open".
    let mut right = slot.min_rect().left().min(rect.right() - PAD - ui_row(BUTTON_WIDTH)) - 12.0;
    let small = ui_font(Weight::Regular, 12.0);
    if status == Status::Partial && job.is_none() {
        let color = p.status_text(p.status_warning, p.surface1);
        let tag = paint_cached_text(ui.painter(), Pos2::new(right, middle), Align2::RIGHT_CENTER,
            "Partial", small.clone(), color);
        right = tag.left() - 10.0;
    }
    if let Some(at) = session.at.filter(|_| rect.width() > ui_row(470.0)) {
        let text = relative_time(at, state.frame_now_secs);
        let at = Pos2::new(right, middle);
        let time = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &text, small.clone(), p.foreground_muted);
        right = time.left() - 12.0;
    }
    let left = rect.left() + TEXT_LEFT;
    let (upper, lower) = (middle - ui_row(9.5), middle + ui_row(9.5));
    let font = ui_font(Weight::Medium, 13.0);
    let (is_hovered, mut is_cut) = (response.hovered(), false);
    let mut write = |at: Pos2, room: f32, text: &str, font: FontId, color: Color32| {
        is_cut |= is_hovered && !text.is_empty() && (room <= 8.0 || truncated_galley(ui.painter(), text, font.clone(), color, room).elided);
        paint_truncated_text(ui.painter(), at.x, at.y, room, text, font, color)
    };
    write(Pos2::new(left, upper), right - left, &session.title, font, p.foreground);
    if let Some(Job::Failed(reason)) = job {
        let text = format!("Not imported: {reason}");
        let color = p.status_text(p.status_danger, p.surface1);
        write(Pos2::new(left, lower), right - left, &text, small, color);
    } else if let Some(reason) = session.skipped.as_deref() {
        write(Pos2::new(left, lower), right - left, reason, small, p.foreground_muted);
    } else {
        // The message is cut first. A path too long for both leaves it a least width.
        let room = if session.preview.is_empty() {
            right - left
        } else {
            let font = small.clone();
            let least = truncated_galley(ui.painter(), &session.preview, font, p.foreground_extra_muted, ui_row(PREVIEW_LEAST));
            right - left - 10.0 - least.size().x
        };
        let (width, is_folder_cut) =
            paint_path(ui.painter(), left, lower, room, &session.folder, small.clone(), p.foreground_muted);
        let from = left + width + 10.0;
        write(Pos2::new(from, lower), right - from, &session.preview, small, p.foreground_extra_muted);
        is_cut |= is_hovered && is_folder_cut;
    }
    response.widget_info(|| {
        let provider = provider_name_cow(&state.providers, &session.provider);
        let name = format!("{}, {provider}, {}, {}, {}", session.title, session.folder, status.label(),
            session.skipped.as_deref().or(session.partial.as_deref()).unwrap_or_default());
        WidgetInfo::selected(Role::CheckBox, ui.is_enabled() && can_tick, is_ticked, name)
    });
    let clicked = response.clicked();
    if is_cut || session.partial.is_some() || session.skipped.is_some() || import.review {
        let mut lines = vec![(session.title.clone(), false)];
        if !session.preview.is_empty() {
            lines.push((session.preview.clone(), false));
        }
        lines.push((session.folder.clone(), false));
        if let Some(model) = &session.model {
            lines.push((model.clone(), false));
        }
        if import.review && !session.handle.is_empty() {
            lines.push((session.handle.clone(), false));
        }
        if let Some(reason) = session.skipped.as_ref().or(session.partial.as_ref()) {
            lines.push((reason.clone(), false));
        }
        if session.missing_folder {
            lines.push(("Restore the original folder or drive, then refresh.".into(), false));
        }
        if let Some(Job::Failed(reason)) = job {
            lines.push((reason.clone(), false));
        }
        lines_tooltip(response, p, &lines);
    }
    (clicked, started)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Ask;
    use crate::session_import::tests::{answer, asks, connected, entry, follow};

    struct Page {
        ctx: egui::Context,
        state: AppState,
        sent: tokio::sync::mpsc::UnboundedReceiver<crate::client::UiCommand>,
    }

    impl Page {
        fn new(sessions: u32) -> Self {
            let ctx = egui::Context::default();
            crate::ui::accept_slow_clicks(&ctx);
            let (mut state, sent) = connected(&["claude", "codex"]);
            state.config.animate_interface = false;
            follow(&mut state);
            let entries: Vec<_> = (0..sessions).map(|n| entry("claude", &n.to_string(), 59 - n % 60)).collect();
            answer(&mut state, "claude", &entries);
            answer(&mut state, "codex", &[]);
            let mut page = Self { ctx, state, sent };
            asks(&mut page.sent);
            page.frame(Vec::new());
            page
        }

        /// The texts on the page, and where they are.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = self.ctx.run_ui(input, |ui| {
                crate::ui::widgets::ScrollKey::clear(ui.ctx());
                if let Some(key) = ScrollKey::take(ui.ctx()) {
                    key.set(ui.ctx());
                }
                show(ui, &mut self.state);
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5))
                    }
                    _ => None,
                })
                .collect()
        }

        fn click(&mut self, label: &str) {
            let texts = self.frame(Vec::new());
            let pos = texts.iter().find(|(text, _)| text == label);
            let pos = pos.unwrap_or_else(|| panic!("no {label} in {texts:?}")).1;
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let button = egui::PointerButton::Primary;
                let modifiers = Modifiers::NONE;
                self.frame(vec![egui::Event::PointerButton { pos, button, pressed, modifiers }]);
            }
        }

        fn press(&mut self, key: Key) {
            let event = |pressed, repeat| egui::Event::Key {
                key, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE,
            };
            self.frame(vec![event(true, false), event(false, false)]);
        }

        fn imports(&mut self) -> Vec<String> {
            let asked = asks(&mut self.sent).into_iter();
            asked.filter_map(|ask| if let Ask::ImportSession { handle, .. } = ask { Some(handle) } else { None }).collect()
        }
    }

    #[test]
    fn live_cli_panel_rescans_and_opens_the_resumed_agent() {
        use crate::client::UiCommand;
        let mut page = Page::new(0);
        page.state.connection = ConnectionState::Connected(serde_json::from_value(
            serde_json::json!({"features":{"liveCliSessions":true}})
        ).unwrap());
        page.frame(vec![]);
        let scan = std::iter::from_fn(|| page.sent.try_recv().ok()).find_map(|cmd| match cmd {
            UiCommand::Ask(ask @ Ask::DiscoverLiveSessions { .. }) => Some(ask),
            _ => None,
        }).unwrap();
        page.state.take_answer(scan, Ok(serde_json::json!({"sessions":[
            {"provider":"codex","pid":123,"token":"one","cwd":"/work","importable":true,"canClose":true}
        ]})));
        page.click("Import snapshot only (keep terminal open)");
        page.click("Import and resume selected");
        let ask = std::iter::from_fn(|| page.sent.try_recv().ok()).find_map(|cmd| match cmd {
            UiCommand::Ask(ask @ Ask::HandoffLiveSession { .. }) => Some(ask),
            _ => None,
        }).unwrap();
        assert!(matches!(ask, Ask::HandoffLiveSession {stop_external:false,..}));
        page.state.take_answer(ask, Ok(serde_json::json!({"agent":{"id":"continued","cwd":"/work"}})));
        assert_eq!(page.state.active_view, ActiveView::Conversation);
        assert_eq!(page.state.selected_agent_id.as_deref(), Some("continued"));
    }

    #[test]
    fn only_rows_in_view_are_laid_out() {
        let mut page = Page::new(1500);
        let rows = page.frame(Vec::new()).iter().filter(|(text, _)| text.starts_with("Session ")).count();
        assert!((3..20).contains(&rows), "{rows} rows");
    }

    #[test]
    fn bulk_selection_and_cancel_leave_only_one_request_in_flight() {
        let mut page = Page::new(1500);
        page.click("Select all matching");
        assert_eq!(page.state.session_import.ticked.len(), 1500);
        page.click("Import 1500 sessions");
        assert_eq!(page.imports().len(), 1);
        page.click("Cancel remaining");
        assert_eq!(page.state.session_import.batch.skipped, 1499);
        assert_eq!(page.state.session_import.ticked.len(), 1499);
        assert!(page.imports().is_empty());
    }

    #[test]
    fn a_click_ticks_a_row_and_its_button_imports_it() {
        let mut page = Page::new(3);
        page.click("Session 1");
        assert_eq!(page.state.session_import.ticked.len(), 1);
        assert_eq!(page.imports(), [""; 0], "a tick imports nothing");
        page.click("Session 2");
        page.click("Import 2 sessions");
        assert_eq!(page.imports(), ["1"], "the other one waits");
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text == "Importing 1 of 2"));
        page.click("Import");
        assert!(page.imports().is_empty());
        assert_eq!(page.state.session_import.batch.total, 3, "it joined the queue");
    }

    #[test]
    fn the_keys_choose_tick_and_import() {
        let mut page = Page::new(3);
        page.press(Key::ArrowDown);
        page.press(Key::ArrowDown);
        assert_eq!(page.state.session_import.cursor, Some(1));
        page.press(Key::Space);
        page.press(Key::ArrowDown);
        page.press(Key::Space);
        assert_eq!(page.state.session_import.ticked.len(), 2);
        page.press(Key::Space);
        page.press(Key::ArrowUp);
        page.press(Key::Enter);
        assert_eq!(page.imports(), ["1"]);
    }

    #[test]
    fn a_key_held_down_counts_once() {
        let mut page = Page::new(3);
        page.press(Key::ArrowDown);
        let down = egui::Event::Key {
            key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        };
        for _ in 0..2 {
            // The second one is a repeat, since the key was not let go.
            page.frame(vec![down.clone()]);
            assert_eq!(page.state.session_import.ticked.len(), 1);
        }
    }

    #[test]
    fn the_arrows_bring_a_row_into_view() {
        let mut page = Page::new(100);
        for _ in 0..40 {
            page.press(Key::ArrowDown);
        }
        page.frame(Vec::new());
        let import = &page.state.session_import;
        assert_eq!(import.cursor, Some(39));
        let title = import.rows()[39].title.clone();
        let texts = page.frame(Vec::new());
        let place = texts.iter().find(|(text, _)| *text == title).expect("the row is laid out").1;
        assert!((0.0..600.0).contains(&place.y), "{place:?}");
    }

    #[test]
    fn a_path_is_cut_only_if_it_does_not_fit_beside_the_message() {
        let mut page = Page::new(0);
        let fits = "/srv/projects/clients/acme/storefront/web-app";
        let long = "/srv/projects/a-long-folder-name".repeat(6);
        let mut entries = [entry("claude", "fits", 9), entry("claude", "long", 8)];
        entries[0]["cwd"] = fits.into();
        entries[1]["cwd"] = long.clone().into();
        answer(&mut page.state, "claude", &entries);
        let texts: Vec<String> = page.frame(Vec::new()).into_iter().map(|(text, _)| text).collect();
        assert!(texts.iter().any(|text| text == fits), "{texts:?}");
        assert!(!texts.contains(&long), "{texts:?}");
        assert!(texts.iter().any(|text| text == "last of long"), "{texts:?}");
    }

    #[test]
    fn a_row_shows_its_whole_text_only_if_it_was_cut() {
        let mut page = Page::new(0);
        page.ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0);
        let mut long = entry("claude", "long", 9);
        long["lastPromptPreview"] = "word ".repeat(40).trim().into();
        answer(&mut page.state, "claude", &[long, entry("claude", "short", 8)]);
        let mut texts_over = |title: &str| {
            let at = page.frame(Vec::new()).into_iter().find(|(text, _)| text == title).unwrap().1;
            page.frame(vec![egui::Event::PointerMoved(at)]);
            for _ in 0..3 {
                page.frame(Vec::new());
            }
            page.frame(Vec::new()).into_iter().filter(|(text, _)| text == title).count()
        };
        assert_eq!(texts_over("Session long"), 2);
        assert_eq!(texts_over("Session short"), 1);
    }

    #[test]
    fn the_box_lists_sessions_of_temporary_folders_and_is_remembered() {
        let mut page = Page::new(0);
        let mut script = entry("claude", "script", 9);
        script["cwd"] = "/tmp/run-1".into();
        answer(&mut page.state, "claude", &[script]);
        let shows = |page: &mut Page, text: &str| page.frame(Vec::new()).iter().any(|(shown, _)| shown == text);
        assert!(shows(&mut page, "Only sessions in temporary folders"));
        assert!(!shows(&mut page, "Session script"));
        page.click("Temporary folders");
        assert!(shows(&mut page, "Session script"));
        assert!(page.state.config.import_temporary);
        page.click("Temporary folders");
        assert!(!shows(&mut page, "Session script"));
    }

    #[test]
    fn a_failed_import_says_why_and_can_be_tried_again() {
        let mut page = Page::new(1);
        page.click("Import");
        let key = page.state.session_import.rows()[0].key.clone();
        page.state.take_import(&key, Err("folder is gone".into()));
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text == "Not imported: folder is gone"));
        page.click("Try again");
        assert_eq!(page.imports(), ["0", "0"]);
    }

    #[test]
    fn without_a_connection_the_page_says_so_in_view() {
        let mut page = Page::new(0);
        page.state.connection = ConnectionState::Disconnected("no route to host".into());
        let texts = page.frame(Vec::new());
        let place = texts.iter().find(|(text, _)| text == "Not connected").expect("a reason").1;
        assert!((0.0..600.0).contains(&place.y), "{place:?}");
    }

    #[test]
    fn an_empty_list_says_why() {
        let mut page = Page::new(0);
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text == "Nothing to import"));
        page.state.session_import.query = "x".into();
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text.starts_with("Looking through")));
        answer(&mut page.state, "claude", &[]);
        answer(&mut page.state, "codex", &[]);
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text == "No matching sessions"));
        page.state.providers.clear();
        assert!(page.frame(Vec::new()).iter().any(|(text, _)| text == "No agent is turned on"));
    }
}
