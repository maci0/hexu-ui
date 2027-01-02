//! The Add project dialog: a folder on the daemon's machine, a clone, or a new folder.

use crate::client::UiCommand;
use crate::display::home_relative;
use crate::icons::Icon;
use crate::protocol::GithubRepoItem;
use crate::state::{AddProjectState, AddProjectTab, AppState};
use crate::sidebar_tree::identity_initial;
use crate::theme::{Palette, identity_color, ui_font, ui_row};
use crate::ui::new_workspace::{KnownProject, known_projects};
use crate::ui::win2k_window;
use crate::win2k::{self, Edge};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, FieldStyle, TextButton, Tone, cached_no_wrap_galley, dialog_backdrop,
    paint_focus_ring, paint_hover, key_hints, notice, paint_icon, paint_path,
    paint_project_icon, paint_selection, paint_spinner, paint_truncated_text,
    row_galley_top, search_field, scroll_into_view, segmented_control, selected_fill, text_field,
    tooltip, truncated_galley,
};
use egui::{
    Align, Color32, CornerRadius, FontId, Key, Layout, Modifiers, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

const TABS: [(AddProjectTab, &str); 3] = [
    (AddProjectTab::Existing, "Folder"),
    (AddProjectTab::Clone, "Clone"),
    (AddProjectTab::NewFolder, "New folder"),
];
const WIDTH: f32 = 560.0;
const PAD: f32 = 20.0;
const ROW_HEIGHT: f32 = 34.0;
const MOST_ROWS: f32 = 8.0;

enum Mark {
    Icon(Icon),
    /// The picture of a project that Hexu knows.
    Project(Option<(String, Arc<[u8]>)>),
}

/// A row of the list and what it adds.
struct Choice {
    mark: Mark,
    title: String,
    detail: String,
    /// Follows from the text in the field, not from an answer to it.
    typed: bool,
    /// Daemon action description for the footer.
    busy: String,
    /// The folder, or what git clones.
    source: String,
    protocol: Option<&'static str>,
}

pub fn show_add_project(ctx: &egui::Context, state: &mut AppState) {
    if !state.add_project.open {
        return;
    }
    if !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        state.add_project.open = false;
        return;
    }
    if state.add_project.busy.is_none() {
        let numbers = [Key::Num1, Key::Num2, Key::Num3];
        for ((tab, _), key) in TABS.into_iter().zip(numbers) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key)) {
                open_tab(&mut state.add_project, tab);
            }
        }
    }
    search(ctx, state);

    let p = state.palette;
    let screen = ctx.viewport_rect();
    let panel = egui::Id::unique("paseo_add_project_panel");
    let mut close = dialog_backdrop(ctx, &p, panel);

    let choices = choices(state);
    let dialog = &mut state.add_project;
    let moved = move_with_keys(ctx, dialog, &choices);
    let width = (screen.width() - 32.0)
        .min(ui_row(WIDTH))
        .max(280.0_f32.min((screen.width() - 16.0).max(0.0)))
        .floor();
    // The top stays in place while the tabs differ in height.
    let pos = Pos2::new(
        (screen.center().x - width * 0.5).floor(),
        (screen.top() + (screen.height() * 0.1).clamp(16.0, 96.0)).floor(),
    );
    // Reserve space for the error using its last measured height.
    let error_id = panel.with("error_height");
    let error_h = ctx.data(|d| d.get_temp::<f32>(error_id)).unwrap_or_default();
    let mut command = None;
    egui::Area::new(panel)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let radius = if p.macos9 || p.win2k || p.nextstep {
                CornerRadius::ZERO
            } else if p.winxp {
                CornerRadius::same(4)
            } else {
                CornerRadius::same(12)
            };
            let shown = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .corner_radius(radius)
                .shadow(p.shadow(ui.visuals().window_shadow))
                .inner_margin(egui::Margin::same(PAD as i8))
                .show(ui, |ui| {
                    ui.set_width((width - 2.0 * PAD).max(0.0));
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut submit = false;
                    let free = dialog.busy.is_none();
                    let has_caption = (p.win2k && crate::win2k::is_active())
                        || (p.winxp && crate::winxp::is_active());
                    if has_caption {
                        close |= win2k_window::dialog_caption(ui, "Add project", PAD);
                        if p.winxp {
                            ui.add_space(6.0);
                        }
                    }
                    ui.add_enabled_ui(free, |ui| {
                        show_header(ui, &p, dialog, has_caption);
                        ui.add_space(14.0);
                        submit = match dialog.tab {
                            AddProjectTab::NewFolder => show_new_folder(ui, &p, dialog),
                            _ => show_search(ui, &p, dialog, &choices, moved, screen.bottom() - error_h),
                        };
                    });
                    let top = ui.cursor().top();
                    if let Some(error) = &dialog.error {
                        ui.add_space(12.0);
                        notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
                    }
                    let height = ui.cursor().top() - top;
                    if height != error_h {
                        ctx.data_mut(|d| d.insert_temp(error_id, height));
                        ctx.request_discard("the error changed its height");
                    }
                    ui.add_space(16.0);
                    let next = next_step(dialog, &choices);
                    let (cancel, press) = show_footer(ui, &p, dialog, next.is_some(), &choices);
                    close |= cancel;
                    command = next.filter(|_| free && (submit || press));
                });
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 12.0, g, 0.92);
            }
        });

    if let Some((busy, command)) = command {
        state.submit_project(busy, command);
    }
    state.add_project.open &= !close;
}

fn open_tab(dialog: &mut AddProjectState, tab: AddProjectTab) {
    if dialog.tab == tab {
        return;
    }
    dialog.tab = tab;
    dialog.focus = true;
    dialog.picked = None;
    dialog.error = None;
    // Empty GitHub searches return the account's newest repositories.
    if tab == AddProjectTab::Clone && dialog.repos.found.is_empty() {
        dialog.repos.ask_now();
    }
}

/// Sends the text of the open tab once it is due.
fn search(ctx: &egui::Context, state: &mut AppState) {
    let dialog = &mut state.add_project;
    let command = match dialog.tab {
        AddProjectTab::Existing => {
            dialog.folders.take_due(ctx).map(|query| UiCommand::DirectorySuggestions { query })
        }
        AddProjectTab::Clone => {
            dialog.repos.take_due(ctx).map(|query| UiCommand::SearchGithubRepos { query })
        }
        AddProjectTab::NewFolder => None,
    };
    if let Some(command) = command {
        state.send_cmd(command);
    }
}

/// Active tab rows (direct input match first).
fn choices(state: &AppState) -> Vec<Choice> {
    let dialog = &state.add_project;
    match dialog.tab {
        AddProjectTab::Existing => {
            let query = dialog.folders.query.trim();
            folder_choices(query, &known_projects(state), &dialog.folders.found)
        }
        AddProjectTab::Clone => repo_choices(dialog.repos.query.trim(), &dialog.repos.found),
        AddProjectTab::NewFolder => Vec::new(),
    }
}

/// Whether the text starts with a Windows drive, such as `C:`.
const fn has_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// Whether the text is a path on the daemon's machine, which may run Windows.
fn is_path(text: &str) -> bool {
    text.starts_with(['/', '~'])
        || text.starts_with("\\\\")
        || (has_drive(text) && text[2..].starts_with(['/', '\\']))
}

/// Basename of path, URL, or `owner/repo`.
fn last_part(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\', ':']).next().unwrap_or(path)
}

/// Matching known projects followed by daemon-discovered folders.
fn folder_choices(query: &str, known: &[KnownProject<'_>], found: &[String]) -> Vec<Choice> {
    let typed = query.trim_end_matches(['/', '\\']);
    let wanted = typed.to_lowercase();
    let row = |mark, name: &str, folder: &str| {
        let shown = home_relative(Path::new(folder));
        Choice {
            mark,
            title: if name.is_empty() { shown.clone() } else { name.to_owned() },
            busy: format!("Opening {shown}"),
            detail: shown,
            typed: false,
            source: folder.to_owned(),
            protocol: None,
        }
    };
    let is_match = |project: &&KnownProject<'_>| {
        let shown = home_relative(Path::new(project.root));
        [project.name, project.root, &shown].iter().any(|text| text.to_lowercase().contains(&wanted))
    };
    let projects = known.iter().filter(is_match);
    let mut rows: Vec<Choice> = projects
        .map(|project| row(Mark::Project(project.image.cloned()), project.name, project.root))
        .collect();
    let found = if query.is_empty() { &[] } else { found };
    if !found.is_empty() {
        let mut seen: HashSet<String> = rows.iter().map(|row| row.source.clone()).collect();
        for folder in found {
            if seen.insert(folder.clone()) {
                rows.push(row(Mark::Icon(Icon::Folder), last_part(folder), folder));
            }
        }
    }
    if is_path(query) && rows.iter().all(|row| row.source != typed && row.detail != typed) {
        let typed = Choice {
            mark: Mark::Icon(Icon::FolderOpen),
            title: query.to_owned(),
            detail: "Open this path".to_owned(),
            typed: true,
            busy: format!("Opening {query}"),
            source: query.to_owned(),
            protocol: None,
        };
        rows.insert(0, typed);
    }
    rows
}

fn repo_choices(query: &str, found: &[GithubRepoItem]) -> Vec<Choice> {
    let is_exact = |repo: &&GithubRepoItem| {
        repo.name_with_owner.eq_ignore_ascii_case(query)
            || repo.clone_url.eq_ignore_ascii_case(query)
    };
    let row = |repo: &GithubRepoItem| Choice {
        mark: Mark::Icon(if repo.visibility == "public" { Icon::Globe } else { Icon::Lock }),
        title: repo.name_with_owner.clone(),
        detail: repo.description.clone().unwrap_or_default(),
        typed: false,
        busy: format!("Cloning {}", repo.name_with_owner),
        source: repo.clone_url.clone(),
        protocol: None,
    };
    let exact = found.iter().find(is_exact);
    let others = found.iter().filter(|repo| !is_exact(repo)).map(row);
    if let Some(exact) = exact {
        let exact = Choice { typed: true, ..row(exact) };
        return std::iter::once(exact).chain(others).collect();
    }
    let typed = |title: &str, detail: &str, protocol| Choice {
        mark: Mark::Icon(Icon::GitBranch),
        title: title.to_owned(),
        detail: detail.to_owned(),
        typed: true,
        busy: format!("Cloning {title}"),
        source: query.to_owned(),
        protocol,
    };
    let is_url = !query.contains(char::is_whitespace)
        && (query.contains("://") || query.starts_with("git@"))
        && !last_part(query).is_empty();
    let parts: Vec<&str> = query.split('/').collect();
    let mut rows = Vec::new();
    if is_url {
        let name = last_part(query).trim_end_matches(".git");
        rows.push(typed(name, "Clone this URL", None));
    } else if matches!(parts.as_slice(), [owner, repo] if !owner.is_empty() && !repo.is_empty())
        && !query.contains(char::is_whitespace)
    {
        rows.push(typed(query, "Over HTTPS", Some("https")));
        rows.push(typed(query, "Over SSH", Some("ssh")));
    }
    rows.extend(others);
    rows
}

/// Whether the daemon still searches for the text of the open tab.
const fn is_searching(dialog: &AddProjectState) -> bool {
    match dialog.tab {
        AddProjectTab::Existing => dialog.folders.is_pending(),
        AddProjectTab::Clone => dialog.repos.is_pending(),
        AddProjectTab::NewFolder => false,
    }
}

/// The row that Enter takes: the one that was picked, or else the first. Rows that answer an
/// older text are only taken when picked.
fn active_row(dialog: &AddProjectState, choices: &[Choice]) -> Option<usize> {
    let picked = dialog.picked.filter(|row| *row < choices.len());
    let first = choices.first().filter(|first| first.typed || !is_searching(dialog));
    picked.or_else(|| first.map(|_| 0))
}

fn move_with_keys(ctx: &egui::Context, dialog: &mut AddProjectState, choices: &[Choice]) -> bool {
    const PAGE: usize = 7;
    let Some(last) = choices.len().checked_sub(1).filter(|_| dialog.busy.is_none()) else {
        return false;
    };
    let at = active_row(dialog, choices);
    let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    let next = if pressed(Key::ArrowDown) {
        at.map_or(0, |at| if at == last { 0 } else { at + 1 })
    } else if pressed(Key::ArrowUp) {
        at.map_or(last, |at| at.checked_sub(1).unwrap_or(last))
    } else if pressed(Key::PageDown) {
        (at.unwrap_or(0) + PAGE).min(last)
    } else if pressed(Key::PageUp) {
        at.unwrap_or(0).saturating_sub(PAGE)
    } else {
        return false;
    };
    dialog.picked = Some(next);
    true
}

/// Why the name cannot be a folder.
fn name_problem(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name == "." || name == ".." {
        Some("Enter a folder name")
    } else if name.contains(['/', '\\']) {
        Some("Use a name without slashes")
    } else if has_drive(name) {
        Some("Use a name without a drive letter")
    } else {
        None
    }
}

/// Primary button action once tab is valid.
fn next_step(dialog: &AddProjectState, choices: &[Choice]) -> Option<(String, UiCommand)> {
    let location = dialog.location.trim();
    if dialog.tab == AddProjectTab::NewFolder {
        let name = dialog.name.trim();
        let usable = !name.is_empty() && name_problem(name).is_none() && !location.is_empty();
        let (parent_path, name) = (location.to_owned(), name.to_owned());
        let command = UiCommand::CreateProjectDirectory { parent_path, name: name.clone() };
        return usable.then(|| (format!("Creating {name}"), command));
    }
    let choice = &choices[active_row(dialog, choices)?];
    let source = choice.source.clone();
    let command = if dialog.tab == AddProjectTab::Existing {
        UiCommand::AddProject { cwd: source }
    } else if location.is_empty() {
        return None;
    } else {
        UiCommand::CloneGithubProject {
            repo: source,
            clone_protocol: choice.protocol.map(ToOwned::to_owned),
            target_directory: location.to_owned(),
        }
    };
    Some((choice.busy.clone(), command))
}

fn show_header(ui: &mut Ui, p: &Palette, dialog: &mut AddProjectState, has_caption: bool) {
    let available = ui.available_width();
    if has_caption {
        // The caption has the title.
        let size = Vec2::new(available, ui_row(CONTROL_HEIGHT));
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        let layout = Layout::left_to_right(Align::Center);
        let mut tabs = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
        if let Some(tab) = segmented_control(&mut tabs, p, &TABS, dialog.tab) {
            open_tab(dialog, tab);
        }
        return;
    }
    let font = ui_font(Weight::SemiBold, 15.0);
    let title = "Add project";
    if available < ui_row(380.0) {
        ui.label(egui::RichText::new(title).font(font).color(p.foreground));
        ui.add_space(8.0);
        if let Some(tab) = segmented_control(ui, p, &TABS, dialog.tab) {
            open_tab(dialog, tab);
        }
        return;
    }
    let size = Vec2::new(available, ui_row(CONTROL_HEIGHT));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let (left, cy) = (row.left(), row.center().y);
    let title_w = paint_truncated_text(ui.painter(), left, cy, size.x, title, font, p.foreground);
    let tabs = row.with_min_x((left + title_w + 16.0).min(row.right()));
    let layout = Layout::right_to_left(Align::Center);
    let mut tabs = ui.new_child(egui::UiBuilder::new().max_rect(tabs).layout(layout));
    if let Some(tab) = segmented_control(&mut tabs, p, &TABS, dialog.tab) {
        open_tab(dialog, tab);
    }
}

/// A field with its name before it (or above it in narrow dialogs).
/// Returns `(changed, entered, field_id)`.
fn labeled_field(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    text: &mut String,
    hint: &str,
    focus: bool,
) -> (bool, bool, egui::Id) {
    let available = ui.available_width();
    let style = FieldStyle::default();
    let field = if available < ui_row(260.0) {
        ui.label(
            egui::RichText::new(label)
                .font(ui_font(Weight::Regular, 12.0))
                .color(p.foreground_muted),
        );
        ui.add_space(4.0);
        text_field(ui, p, label, text, hint, available.max(0.0), style)
    } else {
        let label_w = ui_row(84.0);
        let size = Vec2::new(available, ui_row(CONTROL_HEIGHT));
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        let font = ui_font(Weight::Regular, 13.0);
        let cy = row.center().y;
        paint_truncated_text(
            ui.painter(),
            row.left(),
            cy,
            (label_w - 8.0).max(0.0),
            label,
            font,
            p.foreground_muted,
        );
        let area = row.with_min_x((row.left() + label_w).min(row.right()));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        text_field(&mut child, p, label, text, hint, area.width().max(0.0), style)
    };
    if focus {
        field.request_focus();
    }
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    (field.changed(), entered, field.id)
}

fn show_new_folder(ui: &mut Ui, p: &Palette, dialog: &mut AddProjectState) -> bool {
    let focus = std::mem::take(&mut dialog.focus);
    let (name_changed, name_enter, _) =
        labeled_field(ui, p, "Name", &mut dialog.name, "my-project", focus);
    ui.add_space(8.0);
    let (loc_changed, loc_enter, loc_id) =
        labeled_field(ui, p, "Create in", &mut dialog.location, "~/projects", false);
    if name_changed || loc_changed {
        dialog.error = None;
    }
    let name = dialog.name.trim();
    let name_valid = !name.is_empty() && name_problem(name).is_none();
    let loc_empty = dialog.location.trim().is_empty();
    if name_enter && name_valid && loc_empty {
        ui.memory_mut(|m| m.request_focus(loc_id));
        return false;
    }
    if loc_enter && loc_empty {
        ui.memory_mut(|m| m.request_focus(loc_id));
        return false;
    }
    let submit = name_enter || loc_enter;
    if submit && !name_valid {
        dialog.focus = true;
    }
    submit
}

fn show_search(
    ui: &mut Ui,
    p: &Palette,
    dialog: &mut AddProjectState,
    choices: &[Choice],
    moved: bool,
    bottom: f32,
) -> bool {
    let clones = dialog.tab == AddProjectTab::Clone;
    let now = ui.input(|i| i.time);
    let width = ui.available_width();
    let field = if clones {
        let hint = "Search GitHub or paste a Git URL";
        let field = search_field(ui, p, "repos", &mut dialog.repos.query, hint, width);
        if field.changed() {
            dialog.repos.typed(now);
        }
        field
    } else {
        let hint = "Search folders or enter a path";
        let field = search_field(ui, p, "folders", &mut dialog.folders.query, hint, width);
        if field.changed() {
            dialog.folders.typed(now);
        }
        field
    };
    if field.changed() {
        dialog.picked = None;
        dialog.error = None;
    }
    if std::mem::take(&mut dialog.focus) {
        field.request_focus();
    }
    let search_enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let mut submit = search_enter;
    ui.add_space(8.0);

    // Below the list: the location, stacked status if narrow, the buttons, and the edge of the dialog.
    let stacked_status = footer_status(dialog, choices).is_some() && width < ui_row(380.0);
    let status_h = if stacked_status { ui_row(20.0) + 8.0 } else { 0.0 };
    let location_h = if clones {
        let field_h = if width < ui_row(260.0) {
            ui_row(18.0) + 4.0 + ui_row(CONTROL_HEIGHT)
        } else {
            ui_row(CONTROL_HEIGHT)
        };
        8.0 + field_h
    } else {
        0.0
    };
    let below = location_h + status_h + 16.0 + ui_row(CONTROL_HEIGHT) + PAD + 24.0;
    let room = bottom - ui.cursor().top() - below;
    let row_h = if p.win2k { ui_row(24.0) } else { ui_row(ROW_HEIGHT) };
    let min_h = (row_h * 2.0).min(room.max(row_h));
    let height = (row_h * MOST_ROWS).min(room).max(min_h);
    submit |= show_list(ui, p, dialog, choices, moved, height);
    if clones {
        ui.add_space(8.0);
        let (loc_changed, loc_enter, loc_id) =
            labeled_field(ui, p, "Clone into", &mut dialog.location, "~/projects", false);
        if loc_changed {
            dialog.error = None;
        }
        let loc_empty = dialog.location.trim().is_empty();
        if (search_enter && active_row(dialog, choices).is_some() && loc_empty)
            || (loc_enter && loc_empty)
        {
            ui.memory_mut(|m| m.request_focus(loc_id));
            return false;
        }
        submit |= loc_enter;
    }
    dialog.focus |= submit;
    submit
}

/// Returns whether a row was double-clicked.
fn show_list(
    ui: &mut Ui,
    p: &Palette,
    dialog: &mut AddProjectState,
    choices: &[Choice],
    moved: bool,
    height: f32,
) -> bool {
    if choices.is_empty() {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        if p.win2k {
            win2k::paint_bevel(ui.painter(), rect, win2k::WINDOW, Edge::Sunken);
        }
        show_empty_list(ui, p, dialog, rect);
        return false;
    }
    /// Scrollbar sits beside rows in dialog padding.
    const BAR: f32 = 12.0;
    let active = active_row(dialog, choices);
    let mut submit = false;
    let width = ui.available_width();
    let (mut area, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let mut row_h = ui_row(ROW_HEIGHT);
    if p.win2k {
        win2k::paint_bevel(ui.painter(), area, win2k::WINDOW, Edge::Sunken);
        area = area.shrink(2.0);
        row_h = ui_row(24.0);
    } else {
        area.max.x += BAR;
    }
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(area));
    let list = egui::ScrollArea::vertical()
        .id_salt(("add_project_list", dialog.tab == AddProjectTab::Clone))
        .auto_shrink(false)
        .max_height(area.height());
    list.show_rows(ui, row_h, choices.len(), |ui, visible| {
        let width = if p.win2k { ui.available_width() } else { width };
        let step = row_h + ui.spacing().item_spacing.y;
        if moved && let Some(active) = active {
            let top = ui.cursor().top() - visible.start as f32 * step;
            let target = Rect::from_min_size(
                Pos2::new(ui.cursor().left(), top + active as f32 * step),
                Vec2::new(width, row_h),
            );
            scroll_into_view(ui, target);
        }
        let row_radius = if p.macos9 || p.win2k || p.nextstep {
            0
        } else if p.winxp {
            2
        } else {
            6
        };
        for index in visible {
            let choice = &choices[index];
            let size = Vec2::new(width, row_h);
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            let selected = active == Some(index);
            if selected {
                paint_selection(ui.painter(), p, rect, row_radius, selected_fill(p));
            }
            let hot = !selected && (resp.hovered() || resp.has_focus());
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(row_radius), hot);
            if resp.has_focus() {
                if p.win2k {
                    win2k::paint_focus(
                        ui.painter(),
                        rect.shrink(1.0),
                        p.when_selected(selected).foreground,
                    );
                } else if p.classic_controls() {
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(row_radius),
                        Stroke::new(1.0, p.border_focus),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    paint_focus_ring(ui, p, rect, &resp);
                }
            }
            let cut = paint_choice(
                ui,
                &p.when_selected(selected),
                choice,
                rect,
                dialog.tab == AddProjectTab::Existing,
            );
            let enabled = ui.is_enabled();
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, &choice.title)
            });
            let clicked = resp.clicked();
            let double_clicked = resp.double_clicked();
            if cut && resp.contains_pointer() {
                let tip = if choice.detail.is_empty() {
                    choice.title.clone()
                } else {
                    format!("{}\n{}", choice.title, choice.detail)
                };
                tooltip(resp, p, &tip, None);
            }
            if clicked {
                dialog.picked = Some(index);
                dialog.focus = true;
                submit |= double_clicked;
            }
        }
    });
    submit
}

/// A path without its first folders when it is wider than `most`.
fn path_galley(
    painter: &egui::Painter,
    path: &str,
    font: FontId,
    color: Color32,
    most: f32,
) -> Arc<egui::Galley> {
    let is_wide = |text: &str| {
        cached_no_wrap_galley(painter, text, font.clone(), Color32::PLACEHOLDER).size().x > most
    };
    let mut text = Cow::Borrowed(path);
    let mut ends = path.match_indices(['/', '\\']).skip(1).map(|(at, _)| &path[at..]);
    while is_wide(&text) && let Some(end) = ends.next() {
        text = Cow::Owned(format!("…{end}"));
    }
    truncated_galley(painter, &text, font, color, most)
}

/// A path stands at the right edge, a description follows the name. Returns whether text was cut.
fn paint_choice(ui: &Ui, p: &Palette, choice: &Choice, rect: Rect, detail_right: bool) -> bool {
    let cy = rect.center().y;
    let icon_at = Pos2::new(rect.left() + 17.0, cy);
    match &choice.mark {
        Mark::Icon(icon) => paint_icon(ui, *icon, icon_at, 14.0, p.foreground_muted),
        Mark::Project(image) => {
            let fallback = (identity_color(&choice.title), identity_initial(&choice.title));
            paint_project_icon(ui, icon_at, 16.0, image.as_ref(), fallback);
        }
    }
    let (left, right) = (rect.left() + 34.0, rect.right() - 10.0);
    let avail = (right - left).max(0.0);
    let font = ui_font(Weight::Regular, 13.0);
    let small = ui_font(Weight::Regular, 12.0);
    let color = p.foreground_extra_muted;
    let painter = ui.painter();
    let full_title_w = cached_no_wrap_galley(painter, &choice.title, font.clone(), Color32::PLACEHOLDER).size().x;
    let full_detail_w = if choice.detail.is_empty() {
        0.0
    } else {
        cached_no_wrap_galley(painter, &choice.detail, small.clone(), Color32::PLACEHOLDER).size().x
    };
    if detail_right || choice.typed {
        let most = if choice.detail.is_empty() {
            0.0
        } else {
            (avail - full_title_w.min(avail * 0.55) - 12.0).max(0.0).min(avail * 0.6)
        };
        let room = if most > 16.0 {
            let detail = path_galley(painter, &choice.detail, small, color, most);
            let at = Pos2::new(right - detail.size().x, row_galley_top(painter, cy, &detail));
            painter.galley(at, detail, color);
            (at.x - 12.0 - left).max(0.0)
        } else {
            avail
        };
        let title_cut = if choice.typed && is_path(&choice.title) {
            paint_path(painter, left, cy, room, &choice.title, font, p.foreground).1
        } else {
            paint_truncated_text(painter, left, cy, room, &choice.title, font, p.foreground);
            full_title_w > room + 0.5
        };
        title_cut || (!choice.detail.is_empty() && (most <= 16.0 || full_detail_w > most + 0.5))
    } else {
        let title_w = paint_truncated_text(painter, left, cy, avail, &choice.title, font, p.foreground);
        let detail_left = left + title_w + 10.0;
        let detail_room = (right - detail_left).max(0.0);
        if detail_room > 16.0 {
            paint_truncated_text(painter, detail_left, cy, detail_room, &choice.detail, small, color);
        }
        full_title_w > avail + 0.5
            || (!choice.detail.is_empty() && (detail_room <= 16.0 || full_detail_w > detail_room + 0.5))
    }
}

/// Says why there are no rows, in the middle of the space for them.
fn show_empty_list(ui: &mut Ui, p: &Palette, dialog: &AddProjectState, rect: Rect) {
    let clones = dialog.tab == AddProjectTab::Clone;
    let (query, error) = if clones {
        (&dialog.repos.query, &dialog.repos.error)
    } else {
        (&dialog.folders.query, &dialog.folders.error)
    };
    let searching = is_searching(dialog);
    let text = match error {
        _ if searching => "Searching…".to_owned(),
        Some(error) if clones => format!("{error}\nA Git URL or owner/repo works without it."),
        Some(error) => error.clone(),
        None if !query.trim().is_empty() => {
            (if clones { "No matching repositories" } else { "No matching folders" }).to_owned()
        }
        None if clones => "Type to search, or paste a Git URL".to_owned(),
        None => "Type to search your home folder, or enter a path".to_owned(),
    };
    let room = (rect.width() - 48.0).clamp(40.0, 400.0);
    let font = ui_font(Weight::Regular, 13.0);
    let mut job = egui::text::LayoutJob::simple(text, font, p.foreground_muted, room);
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let top = (rect.center().y - galley.size().y * 0.5).round();
    if searching {
        let shift = 10.0;
        let at = Pos2::new(rect.center().x - galley.size().x * 0.5 - 4.0, rect.center().y);
        paint_spinner(ui.painter(), at, 6.0, p.foreground_muted, ui.input(|i| i.time));
        ui.painter().galley(Pos2::new(rect.center().x + shift, top), galley, p.foreground_muted);
    } else {
        ui.painter().galley(Pos2::new(rect.center().x, top), galley, p.foreground_muted);
    }
}

#[derive(Clone, Copy)]
enum FooterStatus<'a> {
    Busy(&'a str),
    Error(&'a str),
    Hint(&'a str),
}

fn footer_status<'a>(dialog: &'a AddProjectState, choices: &[Choice]) -> Option<FooterStatus<'a>> {
    if let Some(busy) = dialog.busy.as_deref() {
        Some(FooterStatus::Busy(busy))
    } else if dialog.tab == AddProjectTab::NewFolder
        && let Some(problem) = name_problem(&dialog.name)
    {
        Some(FooterStatus::Error(problem))
    } else if (dialog.tab == AddProjectTab::NewFolder && !dialog.name.trim().is_empty()
        || dialog.tab == AddProjectTab::Clone && active_row(dialog, choices).is_some())
        && dialog.location.trim().is_empty()
    {
        Some(FooterStatus::Hint("Enter a destination folder"))
    } else {
        None
    }
}

fn paint_footer_status(ui: &Ui, p: &Palette, rect: Rect, status: FooterStatus<'_>) {
    let cy = rect.center().y;
    let small = ui_font(Weight::Regular, 12.0);
    let (text, room) = match status {
        FooterStatus::Busy(busy) => {
            let at = Pos2::new(rect.left() + 7.0, cy);
            paint_spinner(ui.painter(), at, 6.0, p.foreground_muted, ui.input(|i| i.time));
            let (x, room) = (rect.left() + 22.0, (rect.width() - 22.0).max(0.0));
            paint_truncated_text(ui.painter(), x, cy, room, busy, small.clone(), p.foreground_muted);
            (busy, room)
        }
        FooterStatus::Error(problem) => {
            let color = p.status_text(Tone::Danger.color(p), p.surface1);
            let room = rect.width().max(0.0);
            paint_truncated_text(ui.painter(), rect.left(), cy, room, problem, small.clone(), color);
            (problem, room)
        }
        FooterStatus::Hint(hint) => {
            let room = rect.width().max(0.0);
            paint_truncated_text(
                ui.painter(),
                rect.left(),
                cy,
                room,
                hint,
                small.clone(),
                p.foreground_muted,
            );
            (hint, room)
        }
    };
    let full_w = cached_no_wrap_galley(ui.painter(), text, small, Color32::PLACEHOLDER).size().x;
    if full_w > room + 0.5 && ui.rect_contains_pointer(rect) {
        let resp = ui.interact(rect, ui.make_persistent_id("add_project_footer_status"), Sense::hover());
        tooltip(resp, p, text, None);
    }
}

/// The buttons, with the state of the dialog or its keys before them. Returns whether to close
/// the dialog and whether to go on.
fn show_footer(
    ui: &mut Ui,
    p: &Palette,
    dialog: &AddProjectState,
    ready: bool,
    choices: &[Choice],
) -> (bool, bool) {
    let available = ui.available_width();
    let status = footer_status(dialog, choices);
    let stacked_status = status.is_some() && available < ui_row(380.0);
    if stacked_status && let Some(status) = status {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(available, ui_row(20.0)), Sense::hover());
        paint_footer_status(ui, p, rect, status);
        ui.add_space(8.0);
    }

    let size = Vec2::new(available, ui_row(CONTROL_HEIGHT));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let layout = Layout::right_to_left(Align::Center);
    let mut buttons = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(layout));
    buttons.spacing_mut().item_spacing.x = 8.0;
    let busy = dialog.busy.is_some();
    let go = TextButton::new(
        ButtonKind::Primary,
        match dialog.tab {
            AddProjectTab::Existing => "Open project",
            AddProjectTab::Clone => "Clone project",
            AddProjectTab::NewFolder => "Create project",
        },
    )
    .enabled(ready && !busy)
    .show(&mut buttons, p)
    .clicked();
    // Closing the dialog does not stop the daemon.
    let label = if busy { "Close" } else { "Cancel" };
    let close = TextButton::new(ButtonKind::Secondary, label).show(&mut buttons, p).clicked();

    let left = row.with_max_x(buttons.min_rect().left() - 16.0);
    if left.width() > 24.0 && !stacked_status {
        if let Some(status) = status {
            paint_footer_status(ui, p, left, status);
        } else {
            let layout = Layout::left_to_right(Align::Center);
            let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left).layout(layout));
            // Only the keys that no control shows.
            let switch = if cfg!(target_os = "macos") { "⌘1/2/3" } else { "Ctrl+1/2/3" };
            let hints = [("↑↓", "select"), (switch, "switch")];
            key_hints(&mut left_ui, p, &hints[usize::from(choices.len() < 2)..]);
        }
    }
    (close, go)
}

#[cfg(test)]
mod tests {
    use super::{Choice, folder_choices, is_path, name_problem, repo_choices};
    use crate::protocol::GithubRepoItem;
    use crate::ui::new_workspace::KnownProject;

    fn rows(choices: &[Choice]) -> Vec<(&str, &str, bool)> {
        choices.iter().map(|c| (c.title.as_str(), c.source.as_str(), c.typed)).collect()
    }

    #[test]
    fn folders_follow_the_projects_and_a_path_comes_first() {
        let known = [KnownProject { id: None, root: "/srv/api", name: "API", image: None }];
        let found = ["/srv/api".to_owned(), "/srv/api-docs".to_owned()];
        let list = |query: &str| folder_choices(query, &known, &found);
        assert_eq!(rows(&list("")), [("API", "/srv/api", false)]);
        let both = [("API", "/srv/api", false), ("api-docs", "/srv/api-docs", false)];
        assert_eq!(rows(&list("api")), both);
        // Avoid offering duplicate paths.
        assert_eq!(rows(&list("/srv/api/")), both);
        assert_eq!(rows(&list("/opt/x"))[0], ("/opt/x", "/opt/x", true));
    }

    #[test]
    fn a_typed_repository_can_be_cloned_without_a_search() {
        let repo = GithubRepoItem {
            name_with_owner: "acme/web".into(),
            clone_url: "https://github.com/acme/web.git".into(),
            ..Default::default()
        };
        let found = [repo];
        let list = |query: &str| repo_choices(query, &found);
        let web = ("acme/web", "https://github.com/acme/web.git", false);
        assert_eq!(rows(&list("web")), [web]);
        assert_eq!(rows(&list("Acme/Web")), [(web.0, web.1, true)]);
        let ssh = "git@example.org:x/tool.git";
        assert_eq!(rows(&list(ssh))[0], ("tool", ssh, true));
        let typed = list("acme/api");
        let ways: Vec<_> = typed.iter().filter(|c| c.typed).map(|c| c.protocol).collect();
        assert_eq!(ways, [Some("https"), Some("ssh")]);
        assert!(list("two words/x").iter().all(|c| !c.typed));
    }

    #[test]
    fn only_a_plain_name_makes_a_folder() {
        for name in ["", "app", "~app", ".config"] {
            assert_eq!(name_problem(name), None, "{name}");
        }
        for name in [".", "..", "a/b", "a\\b", "C:", "c:app"] {
            assert!(name_problem(name).is_some(), "{name}");
        }
        for path in ["/srv", "~/x", "C:\\x", "d:/x", "\\\\host\\x"] {
            assert!(is_path(path), "{path}");
        }
        assert!(!is_path("C:x") && !is_path("srv/x"));
    }

    #[test]
    fn list_scales_with_visible_rows_and_winxp_avoids_duplicate_title() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.add_project.open = true;
        state.add_project.folders.query = "proj".into();
        state.add_project.folders.found = (0..400).map(|i| format!("/srv/proj-{i:03}")).collect();
        state.palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::WinXp);
        crate::winxp::set_active(true);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(720.0, 600.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                super::show_add_project(ui.ctx(), &mut state);
            },
        );
        crate::winxp::set_active(false);
        out.textures_delta.clear();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        let painted_rows = texts.iter().filter(|t| t.starts_with("proj-")).count();
        assert!(
            painted_rows > 0 && painted_rows < 25,
            "expected virtualized choice list, painted {painted_rows}"
        );
        // WinXP caption paints a shadow + foreground copy of the title at the same bar; no third body title.
        let titles = texts.iter().filter(|t| t.eq_ignore_ascii_case("add project")).count();
        assert!(titles <= 2, "expected no duplicate WinXP dialog title, found {titles}: {texts:?}");
    }

    #[test]
    fn open_tab_ignores_noop_and_clone_enter_focuses_missing_location() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.add_project.open = true;
        state.add_project.tab = crate::state::AddProjectTab::Clone;
        state.add_project.picked = Some(0);
        state.add_project.error = Some("existing error".into());
        super::open_tab(&mut state.add_project, crate::state::AddProjectTab::Clone);
        assert_eq!(state.add_project.picked, Some(0));
        assert_eq!(state.add_project.error.as_deref(), Some("existing error"));

        // Enter in repo search while destination is empty should move focus to Clone into.
        state.add_project.repos.query = "acme/web".into();
        state.add_project.location.clear();
        state.add_project.focus = true;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(720.0, 600.0));
        let run = |events: Vec<egui::Event>, state: &mut crate::state::AppState| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| super::show_add_project(ui.ctx(), state),
            );
            out.textures_delta.clear();
        };
        run(Vec::new(), &mut state);
        let search_id = ctx.memory(|m| m.focused()).expect("repo search focused");
        run(
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            &mut state,
        );
        run(Vec::new(), &mut state);
        let focused_after = ctx.memory(|m| m.focused());
        assert!(focused_after.is_some() && focused_after != Some(search_id));
        assert!(state.add_project.busy.is_none());
    }

    #[test]
    fn narrow_dialog_and_windows_paths_render_without_clipping_errors() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.add_project.open = true;
        state.add_project.tab = crate::state::AddProjectTab::Clone;
        state.add_project.repos.query = "acme/web".into();
        state.add_project.location.clear();
        let narrow = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(280.0, 320.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(narrow),
                ..Default::default()
            },
            |ui| {
                let p = state.palette;
                let g = super::path_galley(
                    ui.painter(),
                    "C:\\Users\\developer\\workspaces\\very-long-project-name",
                    crate::theme::ui_font(fastframe_fonts::Weight::Regular, 12.0),
                    p.foreground_extra_muted,
                    120.0,
                );
                assert!(g.text().starts_with('…'), "expected Windows path elision: {}", g.text());
                super::show_add_project(ui.ctx(), &mut state);
            },
        );
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }
}
