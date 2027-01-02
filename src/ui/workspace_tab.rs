use super::tabs::{
    CLOSE_W, CONTROL, GAP, HEIGHT, MARK_W, PIECE, PIN_W, WIDEST, cover_title_end, fade_ends, fit_widths, title_tail,
};
use crate::ask::RenameTarget;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::motion;
use crate::state::AppState;
use crate::tabs_layout::{PaneContent, SplitAxis};
use crate::terminal_osc::TerminalCommandStatus;
use crate::theme::{Palette, icon_px, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
use crate::ui::{split, tab_drag};
use crate::ui::widgets::{
    FieldStyle, IconButton, MenuRow, Tone, cached_no_wrap_galley, context_menu, has_open_menu,
    hover_fill, menu_opened, menu_row, menu_row_height, menu_separator, paint_icon, paint_spinner,
    paint_truncated_text, paint_waiting_ring, pointer_in, row_galley_top, text_field, tooltip,
};
use egui::{
    Align, Color32, CornerRadius, Id, Layout, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

/// Tabs shrink to this before the strip scrolls.
const NARROWEST: f32 = 96.0;

pub enum Action {
    Select,
    Close,
    Rename(String),
    /// Closes the tabs beside this one.
    CloseMore(CloseMore),
    Split(SplitAxis),
    /// Shows the tab in place of what the pane has.
    MoveToPane(u64),
    ShowOnlyPane,
    CloseSplitPane(u64),
}

/// Which tabs of a strip to close, seen from one that stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseMore {
    Others,
    Left,
    Right,
}

impl CloseMore {
    /// Whether the tab at `place` is closed when the one at `kept` was asked.
    pub fn takes(self, kept: usize, place: usize) -> bool {
        match self {
            Self::Others => place != kept,
            Self::Left => place < kept,
            Self::Right => place > kept,
        }
    }
}

/// A tab beside those of the agents, for a terminal, a web page or the arena.
pub struct Tab<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub tooltip: &'a str,
    pub icon: Icon,
    pub selected: bool,
    pub loading: bool,
    pub command_status: TerminalCommandStatus,
    pub pinned: bool,
    pub close_label: &'a str,
    /// The name the menu offers to change.
    pub name: Option<&'a str>,
    /// Split pane content target when this tab can be dragged or split into `SplitLayout`.
    pub split_content: Option<PaneContent>,
    /// Split pane currently hosting this tab, if any.
    pub split_pane_id: Option<u64>,
}

/// The room that a strip of tabs takes in the tab bar.
#[derive(Default)]
pub struct Rail {
    tabs: Vec<f32>,
    /// Whether the tabs need more room. The strip then scrolls and has a menu of all of them.
    scrolls: bool,
    /// With the gap before the first tab, or 0 without tabs.
    pub width: f32,
}

impl Rail {
    /// Sizes the tabs to their titles. The strip takes at most half of `available`, or what the
    /// `others` beside it leave of that.
    pub fn new<T: AsRef<str>>(
        ui: &Ui,
        titles: impl Iterator<Item = T>,
        pinned: bool,
        available: f32,
        others: impl FnOnce() -> f32,
    ) -> Self {
        Self::new_with_extras(ui, titles.map(|t| (t, 0.0)), pinned, available, others)
    }

    /// Sizes tabs to their titles plus any per-tab badge width (such as a failed exit-code pill).
    pub fn new_with_extras<T: AsRef<str>>(
        ui: &Ui,
        items: impl Iterator<Item = (T, f32)>,
        pinned: bool,
        available: f32,
        others: impl FnOnce() -> f32,
    ) -> Self {
        let around = MARK_W + CLOSE_W + if pinned { PIN_W } else { 0.0 };
        let mut tabs: Vec<f32> = items
            .map(|(title, extra)| {
                (around + title_width(ui, title.as_ref()) + extra)
                    .ceil()
                    .min(ui_row(WIDEST))
            })
            .collect();
        let mut most = available * 0.5;
        if tabs.iter().map(|width| GAP + width).sum::<f32>() > most {
            most = most.max(available - others());
        }
        if tabs.is_empty() || most < NARROWEST {
            return Self::default();
        }
        // A single tab has no others to scroll to.
        let narrowest = if tabs.len() == 1 { NARROWEST - GAP } else { NARROWEST };
        let natural = tabs.clone();
        let scrolls = !fit_widths(&mut tabs, most - GAP, narrowest);
        if scrolls {
            fill_view(&mut tabs, &natural, most - GAP - CONTROL);
        }
        let width = tabs.iter().map(|width| GAP + width).sum::<f32>().min(most);
        Self { tabs, scrolls, width }
    }

    /// Draws the strip from `left` on. Returns the place of the tab that was clicked.
    pub fn show<'a>(
        &self,
        ui: &mut Ui,
        state: &AppState,
        palette: &Palette,
        id_salt: &str,
        (left, cy): (f32, f32),
        tabs: impl Iterator<Item = Tab<'a>>,
    ) -> Option<(usize, Action)> {
        if self.width == 0.0 {
            return None;
        }
        let height = ui_row(HEIGHT);
        let end = left + self.width;
        let strip = Rect::from_x_y_ranges(
            left + GAP..=if self.scrolls { end - CONTROL } else { end },
            cy - height / 2.0..=cy + height / 2.0,
        );
        let tabs: Vec<Tab> = tabs.collect();
        let layout = Layout::left_to_right(Align::Center);
        let mut row = ui.new_child(UiBuilder::new().max_rect(strip).layout(layout));
        // A classic tab reaches down to its sheet.
        let bottom = super::sidebar::bar_bottom(ui, strip.center().y);
        row.set_clip_rect(strip.with_max_y(bottom).intersect(ui.clip_rect()));
        // A wheel turns the strip sideways.
        row.style_mut().always_scroll_the_only_direction = true;
        // The strip paints its own fades.
        row.spacing_mut().scroll.fade.strength = 0.0;
        let shown = egui::ScrollArea::horizontal()
            .id_salt(id_salt)
            .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut row, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                let mut clicked = None;
                for (i, (tab, width)) in tabs.iter().zip(&self.tabs).enumerate() {
                    clicked = tab
                        .show(ui, state, palette, *width, (i, tabs.len()))
                        .map(|action| (i, action))
                        .or(clicked);
                }
                clicked
            });
        if !self.scrolls {
            return shown.inner;
        }
        let hidden = shown.state.clamped_offset().x;
        if palette.glass.is_none() {
            fade_ends(ui, shown.inner_rect, hidden, self.tabs.iter().copied(), palette.surface_sidebar);
        }
        let center = Pos2::new(end - CONTROL / 2.0, cy);
        let picked = show_menu(ui, palette, id_salt, center, &tabs);
        shown.inner.or(picked.map(|i| (i, Action::Select)))
    }
}

/// Lets the first tabs that fit into `view` grow into its rest, up to their `natural` widths, when that
/// is too narrow for a piece of the next one.
fn fill_view(widths: &mut [f32], natural: &[f32], view: f32) {
    let mut end = -GAP;
    let whole = widths.iter().take_while(|width| {
        let fits = end + GAP + **width <= view;
        end += if fits { GAP + **width } else { 0.0 };
        fits
    });
    let whole = whole.count();
    if whole > 0 && view - end - GAP < PIECE {
        widths[..whole].copy_from_slice(&natural[..whole]);
        fit_widths(&mut widths[..whole], view, NARROWEST);
    }
}

/// A button with a menu of every tab. Returns the place of the one that was picked.
fn show_menu(ui: &Ui, palette: &Palette, id_salt: &str, center: Pos2, tabs: &[Tab]) -> Option<usize> {
    let id = ui.scope_id().with((id_salt, "all"));
    let popup = id.with("menu");
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let escape_pressed = open && ui.input(|i| i.key_pressed(egui::Key::Escape));
    let tip = format!("All {} tabs", tabs.len());
    let button = IconButton::new(Icon::ChevronDown, &tip).small().active(open).show_at(ui, palette, center, id);
    let mut picked = None;
    egui::Popup::menu(&button).id(popup).gap(4.0).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        let p = &palette.on_own_surface();
        let menu_w = ui_row(320.0).min((ui.ctx().viewport_rect().width() - 24.0).max(140.0));
        ui.set_width(menu_w);
        ui.spacing_mut().item_spacing.y = 0.0;
        let max_h = 420.0_f32.min((ui.ctx().viewport_rect().height() - 80.0).max(120.0));
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .show_rows(ui, menu_row_height(), tabs.len(), |ui, visible| {
                for i in visible {
                    #[cfg(test)]
                    tests::MENU_VISITS.set(tests::MENU_VISITS.get() + 1);
                    let tab = &tabs[i];
                    let failed = tab.command_status.failed_badge_text();
                    let row = MenuRow {
                        icon: Some(tab.icon),
                        label: tab.title,
                        detail: failed.as_deref().unwrap_or(""),
                        selected: tab.selected,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        picked = Some(i);
                    }
                }
            });
    });
    let closed_now = open && !egui::Popup::is_id_open(ui.ctx(), popup);
    if picked.is_some() || (closed_now && escape_pressed) {
        button.request_focus();
    }
    picked
}

fn title_font() -> egui::FontId {
    ui_font(Weight::Regular, 13.0)
}

fn title_width(ui: &Ui, title: &str) -> f32 {
    cached_no_wrap_galley(ui.painter(), title, title_font(), Color32::PLACEHOLDER).size().x
}

/// Width required for a terminal command status badge (non-zero only for `Failed(code)`).
pub(crate) fn terminal_status_badge_width(ui: &Ui, status: TerminalCommandStatus) -> f32 {
    let Some(text) = status.failed_badge_text() else {
        return 0.0;
    };
    let icon_s = icon_px(10.0);
    let galley = cached_no_wrap_galley(ui.painter(), &text, ui_mono(10.0), Color32::PLACEHOLDER);
    // Left gap (6) + left pad (5) + icon + inner gap (3) + text + right pad (5)
    (6.0 + 5.0 + icon_s + 3.0 + galley.size().x + 5.0).ceil()
}

/// Paints the leading mark for a terminal tab or pane header reflecting OSC 133/633 status.
pub(crate) fn paint_terminal_status_mark(
    ui: &Ui,
    palette: &Palette,
    center: Pos2,
    status: TerminalCommandStatus,
    default_icon: Icon,
    default_color: Color32,
) {
    match status {
        TerminalCommandStatus::Working => {
            if motion::is_on() {
                paint_spinner(
                    ui.painter(),
                    center,
                    5.5,
                    palette.accent_bright,
                    ui.input(|i| i.time),
                );
            } else {
                paint_waiting_ring(ui.painter(), center, 5.5, palette.accent_bright);
            }
        }
        TerminalCommandStatus::Done => {
            paint_icon(ui, Icon::CircleCheck, center, 14.0, palette.status_success);
        }
        TerminalCommandStatus::Failed(_) => {
            paint_icon(ui, Icon::CircleAlert, center, 14.0, palette.status_danger);
        }
        TerminalCommandStatus::Idle => {
            paint_icon(ui, default_icon, center, 14.0, default_color);
        }
    }
}

/// Paints the `exit N` error pill for failed terminal commands at `right_edge` (aligned right).
/// Returns the horizontal space consumed including leading gap.
pub(crate) fn paint_failed_exit_badge(
    ui: &Ui,
    palette: &Palette,
    status: TerminalCommandStatus,
    right_edge: f32,
    cy: f32,
    bg_surface: Color32,
) -> f32 {
    let Some(text) = status.failed_badge_text() else {
        return 0.0;
    };
    let fill = Tone::Danger.badge_fill(palette);
    let fg = palette.status_text(Tone::Danger.color(palette), bg_surface.blend(fill));
    let icon_s = icon_px(10.0);
    let galley = cached_no_wrap_galley(ui.painter(), &text, ui_mono(10.0), fg);
    let pill_w = (5.0 + icon_s + 3.0 + galley.size().x + 5.0).ceil();
    let pill_h = ui_row(16.0).max((galley.size().y + 4.0).ceil());
    let left = (right_edge - pill_w).floor();
    let top = (cy - pill_h * 0.5).round();
    let pill = Rect::from_min_size(Pos2::new(left, top), Vec2::new(pill_w, pill_h));
    let pill_radius = if palette.macos9 || palette.win2k || palette.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(4)
    };
    ui.painter().rect_filled(pill, pill_radius, fill);
    paint_icon(ui, Icon::CircleAlert, Pos2::new(pill.left() + 5.0 + icon_s * 0.5, cy), 10.0, fg);
    ui.painter().galley(
        Pos2::new(pill.left() + 5.0 + icon_s + 3.0, row_galley_top(ui.painter(), cy, &galley)),
        galley,
        fg,
    );
    pill_w + 6.0
}

impl Tab<'_> {
    /// Draws the tab. `place` is where it stands in the strip, and how many tabs that has.
    pub(super) fn show(&self, ui: &mut Ui, state: &AppState, palette: &Palette, width: f32, place: (usize, usize)) -> Option<Action> {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(HEIGHT)), Sense::hover());
        let id = ui.scope_id().with(self.id);
        let sense = if self.split_content.is_some() {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let tab = ui.interact(rect, id, sense);
        let close_rect =
            Rect::from_center_size(Pos2::new(rect.right() - 14.0, rect.center().y), Vec2::splat(20.0));
        if let Some(content) = &self.split_content {
            if tab.is_pointer_button_down_on()
                && ui.input(|i| i.pointer.primary_pressed())
                && let Some(pos) =
                    ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()))
                && !close_rect.contains(pos)
            {
                tab_drag::begin_content_press(ui.ctx(), state, content.clone(), pos, pos - rect.min);
            } else if tab.drag_started_by(egui::PointerButton::Primary)
                && !tab_drag::is_tracking(ui.ctx())
                && let Some(origin) = ui.input(|i| {
                    i.pointer
                        .press_origin()
                        .or_else(|| i.pointer.interact_pos())
                })
                && !close_rect.contains(origin)
            {
                tab_drag::begin_content_press(
                    ui.ctx(),
                    state,
                    content.clone(),
                    origin,
                    origin - rect.min,
                );
            }
        }
        tab.widget_info(|| {
            let spoken = match self.command_status.spoken_label() {
                Some(status) => format!("{}, {status}", self.title),
                None => self.title.to_owned(),
            };
            WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), self.selected, spoken)
        });
        crate::render_cache::record_widget(&tab);
        let radius = if palette.macos9 || palette.win2k || palette.nextstep {
            CornerRadius::ZERO
        } else if palette.winxp {
            CornerRadius::same(4)
        } else {
            CornerRadius::same(6)
        };
        let close_id = id.with("close");
        let lit = tab.has_focus()
            || ui.memory(|m| m.has_focus(close_id))
            || has_open_menu(ui, &tab)
            || pointer_in(ui, rect);
        let hot = self.selected || lit;
        let fill = if palette.win2k {
            crate::win2k::FACE
        } else if palette.macos9 || palette.nextstep {
            if lit { palette.surface_hover } else if self.selected { palette.surface1 } else { palette.surface3 }
        } else if palette.winxp {
            if self.selected { crate::winxp::WINDOW } else { crate::winxp::FACE }
        } else if self.selected {
            palette.surface_sidebar_selected
        } else {
            hover_fill(palette)
        };
        if palette.classic_controls() {
            super::tabs::paint_classic_tab(ui, palette, rect, self.selected, lit, crate::winxp::WINDOW);
        } else if hot {
            if let Some(g) = palette.glass {
                let style = if self.selected {
                    super::glass::GlassStyle::Pill
                } else {
                    super::glass::GlassStyle::Hover
                };
                super::glass::paint_glass_control(ui.painter(), rect, 6.0, palette, g, style, fill, 1.0);
            } else {
                ui.painter().rect_filled(rect, radius, fill);
            }
        }

        let in_split = self.split_pane_id.is_some();
        let color = if hot || in_split { palette.foreground } else { palette.foreground_muted };
        let cy = rect.center().y;
        let mark = Pos2::new(rect.left() + 16.0, cy);
        if self.loading {
            if motion::is_on() {
                paint_spinner(ui.painter(), mark, 6.0, color, ui.input(|input| input.time));
            } else {
                paint_waiting_ring(ui.painter(), mark, 6.0, color);
            }
        } else if self.command_status != TerminalCommandStatus::Idle {
            paint_terminal_status_mark(ui, palette, mark, self.command_status, self.icon, color);
        } else {
            paint_icon(ui, self.icon, mark, 14.0, color);
        }
        let trailing = CLOSE_W + if self.pinned { PIN_W } else { 0.0 };
        let left = rect.left() + MARK_W;
        let badge_needed = terminal_status_badge_width(ui, self.command_status);
        let badge_w = if badge_needed > 0.0 && rect.right() - trailing - left > badge_needed + 24.0 {
            paint_failed_exit_badge(
                ui,
                palette,
                self.command_status,
                rect.right() - trailing + 2.0,
                cy,
                if hot { palette.surface_sidebar.blend(fill) } else { palette.surface_sidebar },
            )
        } else {
            0.0
        };
        let cut = title_width(ui, self.title) > rect.right() - trailing - badge_w + 1.0 - left;
        let tail = title_tail(cut && !self.pinned && badge_w == 0.0, trailing + badge_w);
        let room = (rect.right() - tail + 1.0 - left).max(0.0);
        paint_truncated_text(ui.painter(), left, cy, room, self.title, title_font(), color);
        if hot && tail < trailing + badge_w {
            cover_title_end(ui, rect, palette.surface_sidebar.blend(fill));
        }
        if in_split && !self.selected && !palette.classic_controls() {
            let stroke = Stroke::new(1.0, palette.border_accent);
            ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
        if tab.has_focus() && !palette.win2k {
            let stroke = Stroke::new(1.0, palette.border_focus);
            ui.painter().rect_stroke(rect, radius, stroke, StrokeKind::Inside);
        }
        if self.pinned {
            let at = Pos2::new(rect.right() - 31.0, cy);
            paint_icon(ui, Icon::Pin, at, 12.0, palette.accent_bright);
        }

        let mut action = (tab.clicked() && !tab_drag::is_active(ui.ctx())).then_some(Action::Select);
        if hot {
            let at = Pos2::new(rect.right() - 14.0, cy);
            let close = IconButton::new(Icon::X, self.close_label).tiny();
            if close.show_at(ui, palette, at, close_id).clicked() {
                action = Some(Action::Close);
            }
        }
        if tab.middle_clicked() {
            action = Some(Action::Close);
        }
        context_menu(&tab, |ui| {
            if let Some(name) = self.name {
                ui.set_width(ui_row(260.0).min((ui.ctx().viewport_rect().width() - 24.0).max(160.0)));
                let target = RenameTarget::Terminal(self.id.to_owned());
                let retry = state.rename_drafts.get(&target).map(String::as_str);
                if let Some(name) = name_field(ui, palette, &tab, name, retry) {
                    action = Some(Action::Rename(name));
                }
            }
            if self.split_content.is_some() {
                let keys = &state.config.keybindings;
                let key = |action| if self.selected { keys.display_for(action) } else { String::new() };
                let item = |ui: &mut Ui, icon: Icon, label: &str, shortcut: &str| {
                    menu_row(
                        ui,
                        palette,
                        MenuRow {
                            icon: Some(icon),
                            label,
                            shortcut,
                            ..Default::default()
                        },
                    )
                    .clicked()
                };
                if item(ui, Icon::Columns2, "Split right", &key(ShortcutAction::SplitRight)) {
                    action = Some(Action::Split(SplitAxis::Horizontal));
                }
                if item(ui, Icon::Rows2, "Split down", &key(ShortcutAction::SplitDown)) {
                    action = Some(Action::Split(SplitAxis::Vertical));
                }
                if let Some(pane_id) = split::replace_rows(ui, state, palette, self.split_pane_id) {
                    action = Some(Action::MoveToPane(pane_id));
                }
                if let Some(pane_id) = self.split_pane_id {
                    if item(ui, Icon::SquareMinus, "Show only this pane", &key(ShortcutAction::UnsplitAll)) {
                        action = Some(Action::ShowOnlyPane);
                    }
                    if item(ui, Icon::X, "Close pane", &key(ShortcutAction::CloseSplitPane)) {
                        action = Some(Action::CloseSplitPane(pane_id));
                    }
                }
                menu_separator(ui, palette);
            }
            // Only terminals can be renamed.
            if self.name.is_some() {
                let row = MenuRow { icon: Some(Icon::Copy), label: "Copy terminal ID", ..Default::default() };
                if menu_row(ui, palette, row).clicked() {
                    crate::clipboard::write_clipboard_text(ui.ctx(), self.id);
                    crate::browser::request_toast(ui.ctx(), Toast::done("Copied terminal ID"));
                }
            }
            let row = MenuRow { icon: Some(Icon::X), label: self.close_label, ..Default::default() };
            if menu_row(ui, palette, row).clicked() {
                action = Some(Action::Close);
            }
            let (place, count) = place;
            let more = [
                (count > 1, Icon::X, "Close other tabs", CloseMore::Others),
                (place > 0, Icon::ArrowLeft, "Close tabs to the left", CloseMore::Left),
                (place + 1 < count, Icon::ArrowRight, "Close tabs to the right", CloseMore::Right),
            ];
            for (offered, icon, label, which) in more {
                let row = MenuRow { icon: Some(icon), label, ..Default::default() };
                if offered && menu_row(ui, palette, row).clicked() {
                    action = Some(Action::CloseMore(which));
                }
            }
        });
        if self.selected {
            reveal_selection(ui, ui.scope_id().with("revealed_tab"), self.id, rect);
        }
        if self.tooltip != self.title || cut || in_split {
            let mut tip = if self.tooltip.is_empty() {
                self.title.to_owned()
            } else {
                self.tooltip.to_owned()
            };
            if in_split {
                if !tip.is_empty() {
                    tip.push('\n');
                }
                tip.push_str("Shown in the split view");
            }
            tooltip(tab, palette, &tip, None);
        }
        action
    }
}

pub(super) fn rename_menu(
    ui: &mut Ui,
    state: &AppState,
    row: &egui::Response,
    target: RenameTarget,
    name: &str,
) -> Option<(RenameTarget, String)> {
    ui.set_width(ui_row(260.0).min((ui.ctx().viewport_rect().width() - 24.0).max(160.0)));
    let retry = state.rename_drafts.get(&target).map(String::as_str);
    name_field(ui, &state.palette, row, name, retry).map(|new| (target, new))
}

fn name_field(
    ui: &mut Ui,
    palette: &Palette,
    row: &egui::Response,
    name: &str,
    retry: Option<&str>,
) -> Option<String> {
    // Only one context menu can be open. Start fresh on each right-click.
    let key = Id::unique("rename_menu_draft");
    let opened = row.secondary_clicked() || menu_opened(ui);
    let mut draft = if opened {
        retry.unwrap_or(name).to_owned()
    } else {
        ui.data(|data| data.get_temp::<String>(key)).unwrap_or_else(|| name.to_owned())
    };
    let field = text_field(ui, palette, "tab_name", &mut draft, "Name", ui.available_width(), FieldStyle::default());
    if opened {
        field.request_focus();
        super::composer::select_all(ui.ctx(), field.id, &draft);
    }
    let new = draft.trim();
    let changed = !new.is_empty() && new != name;
    let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    ui.add_space(4.0);
    let row = MenuRow { icon: Some(Icon::Pencil), label: "Rename", shortcut: "Enter", ..Default::default() };
    let picked = ui.add_enabled_ui(changed, |ui| menu_row(ui, palette, row).clicked()).inner;
    menu_separator(ui, palette);
    let done = (changed && (picked || entered)).then(|| new.to_owned());
    if entered {
        ui.close();
    }
    ui.data_mut(|data| data.insert_temp(key, draft));
    done
}

fn reveal_selection(ui: &Ui, id: Id, tab_id: &str, rect: Rect) {
    let changed = ui.data_mut(|data| {
        let previous = data.get_temp_mut_or_default::<String>(id);
        if previous == tab_id {
            false
        } else {
            previous.clear();
            previous.push_str(tab_id);
            true
        }
    });
    if changed {
        ui.scroll_to_rect(rect, Some(Align::Center));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(super) static MENU_VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn overflow_menu_lays_out_only_visible_rows() {
        let (ctx, state) = super::super::tests::test_ctx_and_state();
        let names: Vec<String> = (0..120).map(|i| format!("Terminal {i:03}")).collect();
        let tabs: Vec<Tab<'_>> = names
            .iter()
            .enumerate()
            .map(|(i, name)| Tab {
                id: name,
                title: name,
                tooltip: name,
                icon: Icon::SquareTerminal,
                selected: i == 0,
                loading: false,
                command_status: TerminalCommandStatus::Idle,
                pinned: false,
                close_label: "Close terminal",
                name: Some(name),
                split_content: None,
                split_pane_id: None,
            })
            .collect();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 520.0));
        let mut run = |open: bool| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let id = ui.scope_id().with(("terms", "all"));
                if open {
                    egui::Popup::open_id(&ctx, id.with("menu"));
                }
                show_menu(ui, &state.palette, "terms", Pos2::new(500.0, 20.0), &tabs);
            });
            out.textures_delta.clear();
        };
        run(true);
        MENU_VISITS.set(0);
        run(false);
        let visits = MENU_VISITS.get();
        assert!((1..=22).contains(&visits), "expected visible-row scaling, visited {visits} rows");
    }

    #[test]
    fn closing_more_tabs_keeps_the_one_that_was_asked() {
        let taken = |which: super::CloseMore| (0..4).filter(|place| which.takes(1, *place)).collect::<Vec<_>>();
        assert_eq!(taken(super::CloseMore::Others), [0, 2, 3]);
        assert_eq!(taken(super::CloseMore::Left), [0]);
        assert_eq!(taken(super::CloseMore::Right), [2, 3]);
    }

    #[test]
    fn a_strip_uses_the_room_that_the_tabs_beside_it_leave() {
        let (ctx, _) = super::super::tests::test_ctx_and_state();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let width = |available, others| {
                Rail::new(ui, ["dev server", "Quick Terminal", "tests"].iter(), false, available, || others).width
            };
            let whole = width(f32::INFINITY, 0.0);
            let bar = whole * 1.5;
            assert_eq!(width(bar, whole * 0.4), whole);
            assert!(width(bar, whole * 0.6) < whole);
            assert!((whole * 0.7..=whole * 0.75).contains(&width(bar, bar)), "half of it is sure");
        });
        out.textures_delta.clear();
    }

    #[test]
    fn tabs_that_fit_use_the_room_that_the_next_one_cannot() {
        let natural = [130.0, 80.0, 130.0];
        let fill = |view: f32| {
            let mut widths = [NARROWEST, 80.0, NARROWEST];
            fill_view(&mut widths, &natural, view);
            widths
        };
        // The second tab does not fit, and 20 are too few to show what it is.
        assert_eq!(fill(NARROWEST + GAP + 20.0), [NARROWEST + 24.0, 80.0, NARROWEST]);
        assert_eq!(fill(NARROWEST + GAP + PIECE), [NARROWEST, 80.0, NARROWEST], "a piece of it shows");
        assert_eq!(fill(NARROWEST + GAP + 80.0 + GAP + 20.0), [120.0, 80.0, NARROWEST]);
        assert_eq!(fill(NARROWEST - 10.0), [NARROWEST, 80.0, NARROWEST], "no tab fits");
    }
}
