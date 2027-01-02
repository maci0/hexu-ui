//! The list above a message box: aliases and slash commands while its text is one slash word, and
//! files and sessions after an `@`.

use crate::answers::{FileHit, SlashCommand};
use crate::display::provider_name_cow;
use crate::icons::{FileIcon, Icon};
use crate::state::{AgentEntry, AppState};
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::composer::{cursor_char_index, take_key};
use crate::ui::widgets::{
    cached_no_wrap_galley, key_cap, key_cap_label, paint_file_icon, paint_focus_ring, paint_hover,
    paint_icon, paint_path, paint_selection, paint_truncated_text, row_galley_top, scroll_into_view,
    selected_fill, text_tooltip, truncated_galley,
};
use egui::{Align, Color32, CornerRadius, EventFilter, FontId, Id, Key, Layout, Modifiers, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::{cmp::Reverse, ops::Range};

const MAX_WIDTH: f32 = 620.0;
const MIXED_SESSION_LIMIT: usize = 3;

/// The part of a message that the list completes, as bytes of the text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Token {
    range: Range<usize>,
    /// What stands after the `/` or `@`.
    query: String,
    mention: bool,
}

/// One row of the list.
struct Offer {
    label: String,
    /// A command's arguments, a file's folder, or a session's project and ID.
    after: String,
    detail: String,
    kind: OfferKind,
    /// What takes the place of the token.
    insert: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OfferKind {
    Alias,
    Plugin,
    Provider,
    Folder,
    File(FileIcon),
    Session,
}

#[derive(Clone, Default)]
struct View {
    field: Option<Id>,
    /// The token that `selected` belongs to.
    token: Token,
    selected: Option<String>,
    /// Escape closes the list until another token starts.
    closed: bool,
    /// The pass that last drew the list.
    shown: u64,
    shown_selection: usize,
    scroll: bool,
}

impl View {
    fn selected_index(&self, offers: &[Offer]) -> usize {
        offers.iter().position(|offer| self.selected.as_ref() == Some(&offer.insert)).unwrap_or(0)
    }
}

fn view_id() -> Id {
    Id::unique("completions")
}

fn load(ctx: &egui::Context, field: Id, token: Option<&Token>) -> View {
    let view = ctx.data(|d| d.get_temp::<View>(view_id()))
        .filter(|view| view.field == Some(field))
        .unwrap_or_default();
    match token {
        Some(token) if view.token == *token => view,
        Some(token) => {
            let same = token.range.start == view.token.range.start && token.mention == view.token.mention;
            View {
                field: Some(field),
                token: token.clone(),
                closed: view.closed && same,
                shown: view.shown,
                scroll: true,
                ..Default::default()
            }
        }
        None => View { shown: view.shown, ..Default::default() },
    }
}

fn store(ctx: &egui::Context, view: View) {
    ctx.data_mut(|d| d.insert_temp(view_id(), view));
}

/// Whether the list was on screen in the last pass. It gets Escape before anything else.
pub fn is_open(ctx: &egui::Context) -> bool {
    let view: Option<View> = ctx.data(|d| d.get_temp(view_id()));
    view.is_some_and(|v| v.shown > 0 && v.shown + 1 >= ctx.cumulative_pass_nr())
}

/// The token at the cursor, which counts characters.
fn token_at(draft: &str, cursor: Option<usize>) -> Option<Token> {
    if let Some(word) = draft.strip_prefix('/')
        && !word.contains(char::is_whitespace)
    {
        return Some(Token { range: 0..draft.len(), query: word.to_owned(), mention: false });
    }
    if !draft.as_bytes().contains(&b'@') {
        return None;
    }
    let end = cursor
        .and_then(|at| draft.char_indices().nth(at))
        .map_or(draft.len(), |(byte, _)| byte);
    let before = &draft[..end];
    let start = before.rfind(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'));
    let word_at = start.map_or(0, |at| at + before[at..].chars().next().map_or(1, char::len_utf8));
    let at = word_at + before[word_at..].find('@')?;
    // Skip an address like `name@example.org`.
    let in_word = before[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '+' | '.' | '-'));
    (!in_word).then(|| Token { range: at..end, query: before[at + 1..].to_owned(), mention: true })
}

/// How well `name` fits what was typed, smaller being better.
fn rank(name: &str, query: &str) -> Option<u8> {
    rank_lowered(name, &query.to_lowercase(), &mut String::new())
}

fn rank_lowered(name: &str, query: &str, scratch: &mut String) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    if name.is_ascii() {
        scratch.clear();
        scratch.push_str(name);
        scratch.make_ascii_lowercase();
    } else {
        *scratch = name.to_lowercase();
    }
    let name = scratch.as_str();
    let at = name.find(query)?;
    let word_start = name[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
    Some(match at {
        0 => 0,
        _ if word_start => 1,
        _ => 2,
    })
}

fn command_offer(kind: OfferKind, name: &str, after: &str, detail: &str) -> Offer {
    let detail = detail.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    Offer {
        label: format!("/{name}"),
        after: after.to_owned(),
        detail: detail.to_owned(),
        kind,
        insert: format!("/{name} "),
    }
}

fn file_offer(hit: &FileHit) -> Offer {
    let path = hit.path.trim_end_matches('/');
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    Offer {
        label: name.to_owned(),
        after: folder.to_owned(),
        detail: String::new(),
        kind: if hit.is_folder() { OfferKind::Folder } else { OfferKind::File(FileIcon::for_name(name)) },
        insert: format!("\"{}\" ", path.replace('"', "\\\"")),
    }
}

fn format_session_reference(entry: &AgentEntry, agent_id: &str) -> String {
    format!("hexu session {:?} (agent ID: {agent_id})", entry.snapshot.display_title())
}

pub(crate) fn session_reference(state: &AppState, agent_id: &str) -> Option<String> {
    let entry = state.agents.get(agent_id)?;
    Some(format_session_reference(entry, agent_id))
}

fn session_offers<'a>(
    query: &str,
    current: Option<&str>,
    agents: impl Iterator<Item = (&'a String, &'a AgentEntry)>,
    limit: usize,
) -> Vec<Offer> {
    let query = query.to_lowercase();
    let mut scratch = String::new();
    let mut matches = Vec::new();
    for (id, entry) in agents {
        if current == Some(id.as_str()) {
            continue;
        }
        let title = entry.snapshot.display_title();
        let title_score = rank_lowered(title, &query, &mut scratch);
        let score = match title_score {
            Some(0) => 0,
            other => {
                let by_id = rank_lowered(id, &query, &mut scratch);
                let Some(score) = other.into_iter().chain(by_id).min() else { continue };
                score
            }
        };
        let key = (score, Reverse(entry.updated_secs), title, id);
        if limit <= MIXED_SESSION_LIMIT {
            // Insertion sort keeps the best three keys ordered. Larger lists use a full sort.
            // https://doc.rust-lang.org/std/primitive.slice.html#method.partition_point
            let at = matches.partition_point(|(existing, _)| *existing < key);
            if at < limit {
                if matches.len() == limit {
                    matches.pop();
                }
                matches.insert(at, (key, entry));
            }
        } else {
            matches.push((key, entry));
        }
    }
    if limit > MIXED_SESSION_LIMIT {
        matches.sort_unstable_by_key(|&(key, _)| key);
    }
    matches.into_iter().take(limit).map(|((_, _, title, id), entry)| Offer {
        label: title.to_owned(),
        after: format!("{} · {id}", entry.project_label),
        detail: String::new(),
        kind: OfferKind::Session,
        insert: format!("{} ", format_session_reference(entry, id)),
    }).collect()
}

/// The commands that match, each name once, those that start with the query first.
fn command_offers(query: &str, all: impl Iterator<Item = (OfferKind, SlashCommand)>) -> Vec<Offer> {
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<_> = all
        .filter_map(|(kind, command)| Some((rank(&command.name, query)?, kind, command)))
        .filter(|(_, _, command)| seen.insert(command.name.clone()))
        .collect();
    found.sort_by_key(|(rank, _, command)| (*rank, command.name != query));
    found.iter().map(|(_, kind, c)| command_offer(*kind, &c.name, &c.argument_hint, &c.description)).collect()
}

/// What the message box completes for the agent on screen, or for a new one in `cwd`.
pub struct Completions<'a> {
    pub agent_id: Option<&'a str>,
    pub cwd: Option<&'a str>,
}

impl Completions<'_> {
    fn offers(&self, state: &mut AppState, token: &Token) -> Vec<Offer> {
        if token.mention {
            if let Some(query) = token.query.strip_prefix("session:") {
                return session_offers(query, self.agent_id, state.agents.iter(), usize::MAX);
            }
            let sessions = session_offers(&token.query, self.agent_id, state.agents.iter(), MIXED_SESSION_LIMIT);
            let hits = self.cwd.map(|cwd| state.files_for(cwd, &token.query)).unwrap_or_default();
            let mut offers: Vec<_> = hits.iter().map(file_offer).collect();
            let at = offers.len().min(3);
            offers.splice(at..at, sessions);
            return offers;
        }
        let from_provider = state.slash_commands_for(self.agent_id);
        let provider = self.agent_id.and_then(|id| Some(state.agents.get(id)?.snapshot.provider.clone()));
        // The New workspace page does not run them.
        let built_in = self.agent_id.map(|_| state.builtin_slash_commands(provider.as_deref())).unwrap_or_default();
        let from_plugins = state.plugin_slash_commands();
        let use_aliases = match self.agent_id {
            Some(_) => state.use_builtin_aliases(),
            None => state.use_draft_aliases(),
        };
        let aliases = state.aliases.aliases.iter().filter(|_| use_aliases).map(|(name, text)| SlashCommand {
            name: name.clone(),
            description: text.clone(),
            argument_hint: String::new(),
        });
        let manages = self.agent_id.is_some() && state.use_builtin_aliases() && state.has_plugin("alias");
        let alias = manages.then(|| SlashCommand {
            name: "alias".into(),
            description: "Define your own slash commands".into(),
            argument_hint: "add | remove | list".into(),
        });
        let all = aliases.chain(alias).map(|c| (OfferKind::Alias, c))
            .chain(built_in.into_iter().map(|c| (OfferKind::Plugin, c)))
            .chain(from_plugins.into_iter().map(|c| (OfferKind::Plugin, c)))
            .chain(from_provider.iter().cloned().map(|c| (OfferKind::Provider, c)));
        let offers = command_offers(&token.query, all);
        match offers.as_slice() {
            // Nothing is left to complete.
            [only] if only.label[1..] == token.query => Vec::new(),
            _ => offers,
        }
    }

    /// Takes the keys of the list before the message box gets them. Returns whether one completed
    /// the text in `draft`.
    pub fn take_keys(&self, ui: &Ui, state: &mut AppState, field: Id, draft: impl Fn(&mut AppState) -> &mut String) -> bool {
        let token = token_at(draft(state), cursor_char_index(ui.ctx(), field));
        let mut view = load(ui.ctx(), field, token.as_ref());
        let Some(token) = token.filter(|_| !view.closed) else {
            store(ui.ctx(), view);
            return false;
        };
        // With a selection already stored, show() can refresh the list once after text input.
        if view.selected.is_some()
            && !ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })))
        {
            return false;
        }
        let offers = self.offers(state, &token);
        if offers.is_empty() {
            store(ui.ctx(), view);
            return false;
        }
        let count = offers.len();
        let mut at = view.selected_index(&offers);
        let plain = |m: Modifiers| m.is_none();
        // The whole command is there already, so Enter sends it.
        let complete = offers[at].insert.trim_end() == &draft(state)[token.range.clone()];
        let mut pick = false;
        ui.input_mut(|i| {
            let mut pressed = |key| take_key(&mut i.events, key, plain);
            if pressed(Key::ArrowDown) {
                at = (at + 1) % count;
                view.scroll = true;
            } else if pressed(Key::ArrowUp) {
                at = (at + count - 1) % count;
                view.scroll = true;
            } else if pressed(Key::Tab) || (!complete && pressed(Key::Enter)) {
                pick = true;
            } else if pressed(Key::Escape) {
                view.closed = true;
            }
        });
        view.selected = Some(offers[at].insert.clone());
        store(ui.ctx(), view);
        if pick {
            complete_with(ui.ctx(), field, draft(state), &token, &offers[at].insert);
        }
        pick
    }

    /// Shows the list above the message box `field`, which is at `anchor`. Returns whether a click
    /// completed the text in `draft`.
    pub fn show(
        &self,
        ui: &Ui,
        p: &Palette,
        state: &mut AppState,
        field: Id,
        anchor: Rect,
        draft: impl Fn(&mut AppState) -> &mut String,
    ) -> bool {
        let token = token_at(draft(state), cursor_char_index(ui.ctx(), field));
        let mut view = load(ui.ctx(), field, token.as_ref());
        let Some(token) = token.filter(|_| !view.closed) else {
            return false;
        };
        let mut offers = self.offers(state, &token);
        if offers.is_empty() {
            return false;
        }
        let selected = view.selected_index(&offers);
        view.selected = Some(offers[selected].insert.clone());
        let scroll = std::mem::take(&mut view.scroll) || view.shown_selection != selected;
        view.shown_selection = selected;
        view.shown = ui.ctx().cumulative_pass_nr();
        store(ui.ctx(), view);
        // The keys above would move the focus otherwise.
        let keys = EventFilter { tab: true, escape: true, horizontal_arrows: true, vertical_arrows: true };
        ui.memory_mut(|m| m.set_focus_lock_filter(field, keys));

        let (provider, model) = match self.agent_id {
            Some(id) => state.agents.get(id).map_or(("", None), |a| {
                (a.snapshot.provider.as_str(), a.snapshot.model.as_deref())
            }),
            None => (state.new_workspace.provider.as_str(), state.new_workspace.model.as_deref()),
        };
        if !token.mention {
            let model = model.or_else(|| {
                let entry = state.providers.iter().find(|entry| entry.provider == provider)?;
                entry.models.as_ref()?.iter().find(|m| m.is_default == Some(true)).map(|m| m.id.as_str())
            });
            for offer in &mut offers {
                add_command_usage(offer, provider, model.unwrap_or_default());
            }
        }
        let name = provider_name_cow(&state.providers, provider);
        let picked = show_list(ui, p, &offers, selected, scroll, anchor, provider, &name);
        if let Some(at) = picked {
            complete_with(ui.ctx(), field, draft(state), &token, &offers[at].insert);
        }
        picked.is_some()
    }
}

/// Puts `insert` in the place of the token, with the cursor after it.
fn complete_with(ctx: &egui::Context, field: Id, draft: &mut String, token: &Token, insert: &str) {
    // The space after the token is already there.
    let separator = draft[token.range.end..].chars().next().filter(|c| c.is_whitespace());
    let insert = if separator.is_some() { insert.trim_end() } else { insert };
    draft.replace_range(token.range.clone(), insert);
    let end = token.range.start + insert.len() + separator.map_or(0, char::len_utf8);
    crate::ui::composer::set_cursor(ctx, field, draft[..end].chars().count());
}

fn add_command_usage(offer: &mut Offer, provider: &str, model: &str) {
    if offer.kind != OfferKind::Provider {
        return;
    }
    let hint = super::mode_rates::command(provider, model, &offer.label);
    if !hint.is_empty() {
        offer.detail = if offer.detail.is_empty() { hint.to_owned() } else { format!("{hint} · {}", offer.detail) };
    }
}

fn paint_text_checked(
    painter: &egui::Painter,
    left_x: f32,
    center_y: f32,
    max_width: f32,
    text: &str,
    font_id: FontId,
    color: Color32,
) -> (f32, bool) {
    if text.is_empty() {
        return (0.0, false);
    }
    if max_width <= 8.0 {
        return (0.0, true);
    }
    let galley = truncated_galley(painter, text, font_id, Color32::PLACEHOLDER, max_width);
    let width = galley.size().x;
    let is_cut = galley.text() != text;
    let top = row_galley_top(painter, center_y, &galley);
    painter.galley(Pos2::new(left_x, top), galley, color);
    (width, is_cut)
}

fn show_list(
    ui: &Ui,
    p: &Palette,
    offers: &[Offer],
    selected: usize,
    scroll: bool,
    anchor: Rect,
    provider: &str,
    provider_name: &str,
) -> Option<usize> {
    const PAD: f32 = 10.0;
    const ICON_W: f32 = 25.0;
    let p = &p.on_own_surface();
    let frame_x = egui::Frame::menu(ui.style()).total_margin().sum().x;
    let max_w = (ui.ctx().viewport_rect().width() - 16.0 - frame_x).max(140.0);
    let min_w = ui_row(160.0).min(max_w);
    let width = (anchor.width() - frame_x)
        .min(ui_row(MAX_WIDTH) - frame_x)
        .min(max_w)
        .max(min_w);
    let compact = width < ui_row(450.0);
    let mentions = matches!(offers[selected].kind, OfferKind::Folder | OfferKind::File(_) | OfferKind::Session);
    let name_font = if mentions { ui_font(Weight::Medium, 13.0) } else { ui_mono(13.0) };
    let mark = Icon::for_provider(provider);
    let small = ui_font(Weight::Regular, 12.0);
    let row_radius_px = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    };
    let row_radius = CornerRadius::same(row_radius_px);
    let glow = if p.classic_controls() || p.high_contrast { 0.0 } else { 0.09 };
    let mut picked = None;
    egui::Popup::new(view_id(), ui.ctx().clone(), anchor, ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(egui::containers::menu::menu_style)
        .align(egui::RectAlign::TOP_START)
        .gap(6.0)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            let row_h = ui_row(if compact { 48.0 } else { 34.0 });
            let room = anchor.top() - ui.ctx().viewport_rect().top();
            let footer_h = ui_row(34.0);
            let footer = room > row_h + footer_h + 32.0;
            let available = room - 28.0 - if footer { footer_h } else { 0.0 };
            let rows = (available / row_h).floor().clamp(1.0, if compact { 5.0 } else { 7.0 });
            let height = (offers.len() as f32).min(rows) * row_h;
            egui::ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .show_rows(ui, row_h, offers.len(), |ui, shown| {
                    if scroll {
                        let content_top = ui.cursor().top() - shown.start as f32 * row_h;
                        let target = Rect::from_min_size(
                            Pos2::new(ui.cursor().left(), content_top + selected as f32 * row_h),
                            Vec2::new(ui.available_width(), row_h),
                        );
                        scroll_into_view(ui, target);
                    }
                    let names = if compact {
                        0.0
                    } else {
                        let measure_start = shown.start.saturating_sub(2);
                        let measure_end = (shown.end + 2).min(offers.len());
                        offers[measure_start..measure_end]
                            .iter()
                            .map(|o| {
                                cached_no_wrap_galley(
                                    ui.painter(),
                                    &o.label,
                                    name_font.clone(),
                                    Color32::PLACEHOLDER,
                                )
                                .size()
                                .x
                            })
                            .fold(0.0, f32::max)
                            .min(width * 0.42)
                            .ceil()
                    };
                    for i in shown {
                        let offer = &offers[i];
                        let size = Vec2::new(ui.available_width(), row_h);
                        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
                        let fill = selected_fill(p).blend(p.accent_bright.gamma_multiply(glow));
                        let hot = i != selected && resp.hovered();
                        if i == selected {
                            paint_selection(ui.painter(), p, rect, row_radius_px, fill);
                        }
                        paint_hover(ui, p, resp.id, rect, row_radius, hot);
                        paint_focus_ring(ui, p, rect, &resp);
                        let under = ui
                            .stack()
                            .bg_color()
                            .blend(if hot { super::widgets::hover_fill(p) } else { fill });
                        let row_p = if p.classic_controls() && i == selected {
                            p.on_selection()
                        } else {
                            p.in_row_on(i == selected || hot, under)
                        };
                        let p = &row_p;
                        let (left, cy, right) = (rect.left() + PAD + ICON_W, rect.center().y, rect.right() - PAD);
                        let icon_at = Pos2::new(rect.left() + PAD + 8.0, cy);
                        let ink = if i == selected && !p.classic_controls() {
                            p.accent_bright
                        } else if i == selected {
                            p.foreground
                        } else {
                            p.foreground_muted
                        };
                        match offer.kind {
                            OfferKind::Alias => paint_icon(ui, Icon::SquareSlash, icon_at, 16.0, ink),
                            OfferKind::Plugin => paint_icon(ui, Icon::Puzzle, icon_at, 16.0, ink),
                            OfferKind::Provider => paint_icon(ui, mark, icon_at, 16.0, ink),
                            OfferKind::Folder => paint_icon(ui, Icon::Folder, icon_at, 16.0, ink),
                            OfferKind::File(icon) => paint_file_icon(ui, icon, icon_at, 16.0),
                            OfferKind::Session => paint_icon(ui, Icon::MessageSquare, icon_at, 16.0, ink),
                        }
                        let two_lines = compact && (!offer.detail.is_empty() || (mentions && !offer.after.is_empty()));
                        let dy = if two_lines { ui_row(9.0) } else { 0.0 };
                        let painter = ui.painter();
                        let name_w = if compact {
                            let full = (right - left).max(0.0);
                            if !mentions && !offer.after.is_empty() {
                                full * 0.65
                            } else {
                                full
                            }
                        } else {
                            names + 1.0
                        };
                        let (used, name_cut) = paint_text_checked(
                            painter,
                            left,
                            cy - dy,
                            name_w,
                            &offer.label,
                            name_font.clone(),
                            p.foreground,
                        );
                        let mut x = left + if compact { used } else { names } + 14.0;
                        let mut after_cut = false;
                        if !mentions && !offer.after.is_empty() {
                            let room = if compact || offer.detail.is_empty() {
                                (right - x).max(0.0)
                            } else {
                                ((right - x) * 0.4).max(0.0)
                            };
                            let (after_w, cut) = paint_text_checked(
                                painter,
                                x,
                                cy - dy,
                                room,
                                &offer.after,
                                small.clone(),
                                p.foreground_muted,
                            );
                            after_cut = cut;
                            x += after_w + 12.0;
                        }
                        let detail = if mentions { &offer.after } else { &offer.detail };
                        if two_lines {
                            x = left;
                        }
                        let detail_room = (right - x).max(0.0);
                        let (_, detail_cut) = if matches!(offer.kind, OfferKind::File(_) | OfferKind::Folder) {
                            paint_path(painter, x, cy + dy, detail_room, detail, small.clone(), p.foreground_muted)
                        } else {
                            paint_text_checked(painter, x, cy + dy, detail_room, detail, small.clone(), p.foreground_muted)
                        };
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                ui.is_enabled(),
                                i == selected,
                                &offer.label,
                            )
                        });
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            picked = Some(i);
                        }
                        if resp.hovered() && (name_cut || after_cut || detail_cut) {
                            let full = match offer.kind {
                                OfferKind::File(_) | OfferKind::Folder => {
                                    if offer.after.is_empty() {
                                        offer.label.clone()
                                    } else {
                                        format!("{}/{}", offer.after, offer.label)
                                    }
                                }
                                OfferKind::Session => {
                                    if offer.after.is_empty() {
                                        offer.label.clone()
                                    } else {
                                        format!("{}\n{}", offer.label, offer.after)
                                    }
                                }
                                OfferKind::Alias | OfferKind::Plugin | OfferKind::Provider => {
                                    let head = if offer.after.is_empty() {
                                        offer.label.clone()
                                    } else {
                                        format!("{} {}", offer.label, offer.after)
                                    };
                                    if detail.is_empty() {
                                        head
                                    } else {
                                        format!("{head}\n{detail}")
                                    }
                                }
                            };
                            text_tooltip(resp, p, &full, small.clone());
                        }
                    }
                });
            if footer {
                let source = match offers[selected].kind {
                    OfferKind::Alias => "Alias",
                    OfferKind::Plugin => "Plugin",
                    OfferKind::Provider => provider_name,
                    OfferKind::File(_) => "File",
                    OfferKind::Folder => "Folder",
                    OfferKind::Session => "Session",
                };
                let status = if offers.len() > 1 {
                    format!("{source} · {} of {}", selected + 1, offers.len())
                } else {
                    source.to_owned()
                };
                let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), footer_h), Sense::hover());
                show_footer(ui, p, bar.shrink2(Vec2::new(PAD, 0.0)), &status);
            }
        });
    picked
}

fn show_footer(ui: &mut Ui, p: &Palette, bar: Rect, status: &str) {
    let y = bar.top() + 3.0;
    ui.painter().hline(bar.x_range(), y, egui::Stroke::new(1.0, p.border));
    let bar = bar.with_min_y(y + 2.0);
    let layout = Layout::right_to_left(Align::Center);
    let mut hints = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(layout));
    hints.spacing_mut().item_spacing.x = 5.0;
    if bar.width() > ui_row(330.0) {
        key_cap_label(&mut hints, "close", p.foreground_muted);
        key_cap(&mut hints, p, "Esc");
        hints.add_space(10.0);
    }
    let has_hints = bar.width() > ui_row(210.0);
    if has_hints {
        key_cap_label(&mut hints, "insert", p.foreground_muted);
        key_cap(&mut hints, p, "Tab");
    }
    let status_w = if has_hints {
        (hints.available_width() - 8.0).max(0.0)
    } else {
        hints.available_width()
    };
    paint_truncated_text(
        ui.painter(), bar.left(), bar.center().y, status_w,
        status, ui_font(Weight::Regular, 12.0), p.foreground_muted,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_hint_only_changes_provider_command_display() {
        for kind in [OfferKind::Provider, OfferKind::Plugin, OfferKind::Alias] {
            let mut offer = command_offer(kind, "fast", "", "Toggle");
            let insert = offer.insert.clone();
            add_command_usage(&mut offer, "codex", "gpt-6.3-astra");
            assert_eq!(offer.insert, insert);
            assert_eq!(offer.detail, if kind == OfferKind::Provider { "2× · Toggle" } else { "Toggle" });
        }
    }

    fn names(query: &str, all: &[&str]) -> Vec<String> {
        let all = all.iter().map(|name| SlashCommand { name: (*name).to_owned(), ..Default::default() });
        command_offers(query, all.map(|c| (OfferKind::Provider, c))).into_iter().map(|o| o.label).collect()
    }

    #[test]
    fn commands_that_start_with_the_query_come_first() {
        let all = ["review", "fix", "docs:fix", "prefix", "fix"];
        assert_eq!(names("fix", &all), ["/fix", "/docs:fix", "/prefix"]);
        assert_eq!(names("fix", &["fix-all", "fix"]), ["/fix", "/fix-all"]);
        assert_eq!(names("FIX", &all).len(), 3);
        assert_eq!(names("", &all), ["/review", "/fix", "/docs:fix", "/prefix"]);
        assert!(names("none", &all).is_empty());
    }

    #[test]
    fn the_source_and_description_follow_the_winning_command() {
        let cmd = |name: &str, description: &str| SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            ..Default::default()
        };
        let commands = [
            (OfferKind::Alias, cmd("review-all", "My alias")),
            (OfferKind::Plugin, cmd("review", "Plugin action")),
            (OfferKind::Provider, cmd("review", "Built-in action")),
        ];
        let offers = command_offers("review", commands.into_iter());
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0].kind, OfferKind::Plugin);
        assert_eq!(offers[0].detail, "Plugin action");
        assert_eq!(offers[1].kind, OfferKind::Alias);
    }

    #[test]
    fn closing_completions_in_chat_does_not_hide_them_in_a_new_message() {
        let ctx = egui::Context::default();
        let token = token_at("/fix", None);
        let chat = Id::unique("chat");
        let mut view = load(&ctx, chat, token.as_ref());
        view.closed = true;
        store(&ctx, view);
        assert!(load(&ctx, chat, token.as_ref()).closed);
        assert!(!load(&ctx, Id::unique("draft"), token.as_ref()).closed);
    }

    #[test]
    fn a_token_is_one_slash_word_or_an_at_word_at_the_cursor() {
        let at = |draft: &str, cursor| token_at(draft, cursor).map(|t| (t.range, t.query, t.mention));
        assert_eq!(at("/fi", None), Some((0..3, "fi".into(), false)));
        assert_eq!(at("/", Some(1)), Some((0..1, String::new(), false)));
        assert_eq!(at("/fix it", None), None);
        assert_eq!(at("see @src/ma", None), Some((4..11, "src/ma".into(), true)));
        assert_eq!(at("see @src/ma now", Some(11)), Some((4..11, "src/ma".into(), true)));
        assert_eq!(at("see @src now", None), None);
        assert_eq!(at("grüße @ä", Some(8)), Some((8..11, "ä".into(), true)));
        assert_eq!(at("(@a", None), Some((1..3, "a".into(), true)));
        for draft in ["", "fix", "a /fix", "me@example.org", "first.last@host"] {
            assert_eq!(at(draft, None), None, "{draft}");
        }
    }

    #[test]
    fn completing_keeps_the_text_around_the_token() {
        let ctx = egui::Context::default();
        let id = Id::unique("field");
        let complete = |draft: &str, cursor: usize, insert: &str| {
            let mut text = draft.to_owned();
            let token = token_at(draft, Some(cursor)).unwrap();
            complete_with(&ctx, id, &mut text, &token, insert);
            (text, cursor_char_index(&ctx, id).unwrap())
        };
        assert_eq!(complete("see @ma", 7, "\"src/main.rs\" "), ("see \"src/main.rs\" ".into(), 18));
        assert_eq!(complete("see @ma now", 7, "\"src/main.rs\" "), ("see \"src/main.rs\" now".into(), 18));
        assert_eq!(
            complete("see @ma\u{a0}now", 7, "hexu session \"Main\" (agent ID: main-id) "),
            ("see hexu session \"Main\" (agent ID: main-id)\u{a0}now".into(), 44),
        );
        assert_eq!(complete("/fi", 3, "/fix "), ("/fix ".into(), 5));
    }

    #[test]
    fn a_file_shows_its_name_before_its_folder() {
        let hit: FileHit = serde_json::from_value(serde_json::json!({"path": "src/ui/a \"b\".rs", "kind": "file"})).unwrap();
        let offer = file_offer(&hit);
        assert_eq!((offer.label.as_str(), offer.after.as_str()), ("a \"b\".rs", "src/ui"));
        assert_eq!(offer.insert, "\"src/ui/a \\\"b\\\".rs\" ");
    }

    #[test]
    fn sessions_match_titles_and_ids_but_exclude_the_current_session() {
        let entry = |title: &str, updated| {
            let mut entry = AgentEntry::from_snapshot(crate::protocol::AgentSnapshot {
                title: Some(title.to_owned()),
                cwd: "/projects/hexu-ui".to_owned(),
                ..Default::default()
            }, None);
            entry.updated_secs = Some(updated);
            entry
        };
        let agents = [
            ("old-id".to_owned(), entry("Fix \"tabs\"", 1)),
            ("new-id".to_owned(), entry("Fix \"tabs\"", 2)),
            ("current-id".to_owned(), entry("Fix columns", 3)),
        ];
        let offers = session_offers("fix", Some("current-id"), agents.iter().map(|(id, entry)| (id, entry)), usize::MAX);
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0].kind, OfferKind::Session);
        assert_eq!(offers[0].label, "Fix \"tabs\"");
        assert_eq!(offers[0].after, "hexu-ui · new-id");
        assert_eq!(offers[0].insert, "hexu session \"Fix \\\"tabs\\\"\" (agent ID: new-id) ");
        let by_id = session_offers("old-id", None, agents.iter().map(|(id, entry)| (id, entry)), 1);
        assert_eq!(by_id.len(), 1);
        assert!(by_id[0].insert.ends_with("(agent ID: old-id) "));
    }

    #[test]
    fn session_keys_refresh_after_an_idle_frame() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let field = Id::unique("test-session-completion");
        let list = Completions { agent_id: None, cwd: None };
        state.composer_text = "@session:run".into();
        let mut pass = |events| {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                list.take_keys(ui, &mut state, field, |s| &mut s.composer_text);
            }).drop_without_applying_deltas();
            state.composer_text.clone()
        };
        assert_eq!(pass(vec![]), "@session:run");
        assert_eq!(pass(vec![]), "@session:run");
        let tab = egui::Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(pass(vec![tab]), "hexu session \"Running task\" (agent ID: agent-0) ");
    }

    #[test]
    fn selection_follows_the_reference_when_async_file_results_arrive() {
        let id = "session-id".to_owned();
        let entry = AgentEntry::from_snapshot(crate::protocol::AgentSnapshot {
            title: Some("Main work".to_owned()),
            ..Default::default()
        }, None);
        let mut offers = session_offers("main", None, std::iter::once((&id, &entry)), 3);
        let view = View { selected: Some(offers[0].insert.clone()), ..Default::default() };
        assert_eq!(view.selected_index(&offers), 0);

        let hit = serde_json::from_value(serde_json::json!({"path": "src/main.rs", "kind": "file"})).unwrap();
        offers.insert(0, file_offer(&hit));
        assert_eq!(view.selected_index(&offers), 1);
    }

    #[test]
    fn narrow_completion_popup_fits_viewport_without_overflow() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let offers = vec![
            command_offer(
                OfferKind::Alias,
                "very-long-command-name-for-narrow-view",
                "add | remove | list",
                "A detailed description that should truncate cleanly on narrow windows",
            ),
            file_offer(
                &serde_json::from_value(serde_json::json!({
                    "path": "crates/deep/nested/folder/structure/component.rs",
                    "kind": "file"
                }))
                .unwrap(),
            ),
        ];
        for width in [220.0_f32, 360.0, 680.0] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0));
            let anchor = Rect::from_min_size(Pos2::new(8.0, 320.0), Vec2::new(width - 16.0, 44.0));
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    show_list(ui, &state.palette, &offers, 0, false, anchor, "claude", "Claude");
                },
            );
            for clipped in &out.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    assert!(
                        rect.right() <= width + 1.0,
                        "text {:?} overflowed viewport {width}: {rect:?}",
                        text.galley.text()
                    );
                }
            }
            out.drop_without_applying_deltas();
        }
    }
}
