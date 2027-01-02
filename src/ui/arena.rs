mod anime;
mod antics;
mod art;
mod canvas;
mod comparison;
mod stage;

use crate::arena::fight::{Activity, Bout, Corner, Doing, Fight, Ruling, audio};
use crate::arena::{self, ModelChoice, Participant, ROLES, Round, Stage, Theme};
use crate::display::{model_name, provider_name};
use crate::protocol::{AgentStatus, ProviderSnapshotEntry};
use crate::sound::effects::Effects;
use crate::state::{ActiveView, AppState};

use super::composer::{DISC, composer_frame, composer_text_well, send_disc, take_send_key};
use super::model_picker;
use super::plugins::PAGE_WIDTH;
use super::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, MenuRow, SelectStyle, TextButton, Tone, badge, card,
    confirm_dialog, confirm_removal, menu_row, menu_separator, message_box_height, message_editor,
    muted, page, page_column, page_header, paint_edge_fade, select, tooltip, tooltip_text,
};
use super::workspace_tab::{Action, Rail, Tab};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use art::Art;
use egui::{
    Align, Color32, Id, Layout, Rect, RichText, Role, Sense, Stroke, TextureHandle, TextureOptions,
    Ui, UiBuilder, pos2, vec2,
};
use fastframe_fonts::Weight;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Longer than the victory cheer, the last and longest clip.
const AUDIO_IDLE: Duration = Duration::from_secs(4);
const TITLE: &str = "Agent Arena";
/// Between two cards.
const GAP: f32 = 12.0;

pub fn rail(ui: &Ui, state: &AppState, available: f32) -> Rail {
    let pinned = state.config.builtin_plugin_uis.use_agent_arena()
        && state
            .arena
            .is_pinned_for_active(state.selected_workspace_id.as_deref());
    Rail::new(ui, pinned.then_some(TITLE).into_iter(), true, available, || available)
}

pub fn show_rail(ui: &mut Ui, state: &mut AppState, p: &Palette, left: f32, rail: &Rail, cy: f32) -> f32 {
    let Some(workspace_id) = state
        .selected_workspace_id
        .clone()
        .filter(|id| {
            state.config.builtin_plugin_uis.use_agent_arena() && state.arena.is_pinned_to(id)
        })
    else {
        return left;
    };
    let entry = Tab {
        id: "workspace_arena_tab",
        title: TITLE,
        tooltip: TITLE,
        icon: Icon::Swords,
        selected: state.active_view == ActiveView::Arena,
        loading: state
            .arena
            .session(Some(&workspace_id))
            .round
            .as_ref()
            .is_some_and(Round::active),
        command_status: Default::default(),
        pinned: true,
        close_label: "Close Agent Arena",
        name: None,
        split_content: None,
        split_pane_id: None,
    };
    let close_confirm_id = Id::unique("arena-close-confirm");
    match rail.show(ui, state, p, "workspace_arena_tab", (left, cy), std::iter::once(entry)) {
        Some((_, Action::Select)) => state.active_view = ActiveView::Arena,
        Some((_, Action::Close)) => {
            let active = state
                .arena
                .session(Some(&workspace_id))
                .round
                .as_ref()
                .is_some_and(Round::active);
            if active {
                ui.ctx().data_mut(|d| d.insert_temp(close_confirm_id, workspace_id.clone()));
            } else {
                for command in state.arena.close_workspace(&workspace_id) {
                    state.send_cmd(command);
                }
                if state.active_view == ActiveView::Arena {
                    state.active_view = ActiveView::Conversation;
                }
            }
        }
        Some((
            _,
            Action::Rename(_)
            | Action::CloseMore(_)
            | Action::Split(_)
            | Action::MoveToPane(_)
            | Action::ShowOnlyPane
            | Action::CloseSplitPane(_),
        ))
        | None => {}
    }
    let pending_close = ui
        .ctx()
        .data(|d| d.get_temp::<String>(close_confirm_id))
        .filter(|id| id == &workspace_id);
    if pending_close.is_some() {
        let active = state
            .arena
            .session(Some(&workspace_id))
            .round
            .as_ref()
            .is_some_and(Round::active);
        if !active {
            ui.ctx().data_mut(|d| d.remove::<String>(close_confirm_id));
        } else {
            let answer = confirm_dialog(
                ui.ctx(),
                p,
                "arena_close_confirm",
                ui_row(420.0),
                "Close Agent Arena?",
                |ui| {
                    ui.add(
                        egui::Label::new(muted(
                            p,
                            "Closing Agent Arena stops the active round and cancels its running agents.",
                        ))
                        .wrap(),
                    );
                },
                TextButton::new(ButtonKind::Danger, "Stop and close"),
            );
            if let Some(confirmed) = answer {
                ui.ctx().data_mut(|d| d.remove::<String>(close_confirm_id));
                if confirmed {
                    for command in state.arena.close_workspace(&workspace_id) {
                        state.send_cmd(command);
                    }
                    if state.active_view == ActiveView::Arena {
                        state.active_view = ActiveView::Conversation;
                    }
                }
            }
        }
    }
    left + rail.width
}

/// The stage and its audio live only while the arena is open.
#[derive(Clone)]
struct Show {
    theme: Theme,
    art: Arc<OnceLock<Art>>,
    badges: [Option<(Icon, u32, TextureHandle)>; 2],
    last: f64,
    player: Option<Arc<Effects>>,
    loop_audio: bool,
    last_sound: f64,
    workspace: Option<Arc<str>>,
}

fn show_id() -> Id {
    Id::unique("arena-show")
}

pub fn release(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Show>(show_id()));
}

/// Art-pixel screen scale and visible stage crop.
fn frame_stage(width: f32, height: f32, ppp: f32) -> (f32, stage::View) {
    const LEAST_WIDTH: f32 = 400.0;
    const LEAST_ROWS: f32 = 160.0;
    let (across, down) = (width * ppp, height * ppp);
    let zoom = (across / LEAST_WIDTH).min(down / LEAST_ROWS).floor().max(1.0);
    let width = (across / zoom / 2.0).floor() * 2.0;
    let width = width.min(art::STAGE.x);
    let height = (down / zoom).floor().clamp(LEAST_ROWS, art::STAGE.y);
    let view = stage::View {
        left: (art::STAGE.x - width) * 0.5,
        // The sky goes first.
        top: art::STAGE.y - height,
        width,
        height,
    };
    (zoom, view)
}

/// A provider's logo as pixels for the banner of a side.
fn logo(ctx: &egui::Context, kept: &mut Option<(Icon, u32, TextureHandle)>, icon: Icon, size: u32) -> Option<TextureHandle> {
    if let Some((known, at, texture)) = kept
        && *known == icon
        && *at == size
    {
        return Some(texture.clone());
    }
    let hint = egui::SizeHint::Size { width: size, height: size, maintain_aspect_ratio: true };
    let mut image = egui_extras::image::load_svg_bytes_with_size(icon.bytes(), hint, &Default::default()).ok()?;
    for pixel in image.pixels_mut() {
        *pixel = if pixel.a() > 96 { Color32::WHITE } else { Color32::TRANSPARENT };
    }
    let texture = ctx.load_texture("arena-badge", image, TextureOptions::NEAREST);
    *kept = Some((icon, size, texture.clone()));
    Some(texture)
}

/// What the fighters are called: their provider, or their model where both have the same one.
fn fighter_names(providers: &[ProviderSnapshotEntry], choices: [&ModelChoice; 2]) -> [String; 2] {
    let [a, b] = choices;
    if a.provider.is_empty() || b.provider.is_empty() {
        return [ROLES[0].to_owned(), ROLES[1].to_owned()];
    }
    let provider = |choice: &ModelChoice| provider_name(providers, &choice.provider);
    if a.provider != b.provider {
        return [provider(a), provider(b)];
    }
    match (&a.model, &b.model) {
        (Some(first), Some(second)) if first != second => {
            [first, second].map(|id| model_name(providers, &a.provider, id).into_owned())
        }
        _ => ["A", "B"].map(|letter| format!("{} {letter}", provider(a))),
    }
}

type Status = (Tone, String);

/// What the picture shows, which the text must not run ahead of.
struct Seen {
    names: [String; 2],
    /// The verdict once the picture has told it.
    ruling: Ruling,
    /// One a role.
    status: [Status; 3],
}

/// How a role is doing, in the words for both the picture and the text. `asks` tells that its agent
/// waits for the user, `over` that the end of the duel has been shown.
fn status(round: &Round, index: usize, asks: bool, ruling: Ruling, over: bool, theme: Theme) -> Status {
    let role = &round.roles[index];
    let judge = index == 2;
    let (tone, text) = match (ruling, &role.stage) {
        (Ruling::Winner(winner), _) if winner == index => (Tone::Success, if over { "Champion" } else { "Finishing it" }),
        (Ruling::Winner(_), _) if !judge => (Tone::Neutral, if over { art::set(theme).prey } else { "Begs for mercy" }),
        (Ruling::Tie, _) if !judge => (Tone::Success, "Spared"),
        (_, Stage::Waiting) => (Tone::Neutral, "Waits for both answers"),
        (_, Stage::Creating(..)) => (Tone::Neutral, "Starting"),
        (_, Stage::Running) if asks => (Tone::Warning, "Needs you"),
        (_, Stage::Running) => match &role.activity.doing {
            Some(Doing::Thinking) => (Tone::Info, "Thinking"),
            Some(Doing::Writing) => (Tone::Info, "Writing"),
            Some(Doing::Tool(name)) => return (Tone::Info, format!("Using {name}")),
            None => (Tone::Info, "Working"),
        },
        (_, Stage::Reading(..) | Stage::Answer(_)) if judge => (Tone::Success, "Has decided"),
        (_, Stage::Reading(..) | Stage::Answer(_)) => (Tone::Success, "Answer ready"),
        (_, Stage::Failed(_)) if round.stopped => (Tone::Neutral, "Stopped"),
        (_, Stage::Failed(_)) => (Tone::Danger, "Failed"),
    };
    (tone, text.to_owned())
}

/// Stage viewport (capped at `height`).
fn show_stage(ui: &mut Ui, state: &mut AppState, height: f32) -> Seen {
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point();
    let theme = state.arena.theme();
    let workspace = state.selected_workspace_id.clone();
    let workspace = workspace.as_deref();
    let mut show = ctx.data(|d| d.get_temp::<Show>(show_id())).filter(|show| show.theme == theme).unwrap_or_else(|| Show {
        theme,
        art: art::load(&ctx, theme),
        badges: [None, None],
        last: ui.input(|i| i.time),
        player: None,
        loop_audio: false,
        last_sound: 0.0,
        workspace: workspace.map(Arc::from),
    });

    let (zoom, view) = frame_stage(ui.available_width(), height, ppp);
    let size = vec2(view.width, view.height) * zoom / ppp;
    // Before a round the stage can be played with. The keyboard skips it: nothing there is needed.
    let animates = state.config.animates_interface() && state.config.animation_effects.graph_and_arena;
    let playful = animates && state.arena.session(workspace).round.is_none();
    let sense = if playful { Sense::CLICK } else { Sense::hover() };
    let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), size.y), sense);
    let left = ((row.left() + (row.width() - size.x) * 0.5) * ppp).round() / ppp;
    let rect = Rect::from_min_size(pos2(left, (row.top() * ppp).round() / ppp), size);

    let asks = |id: &str| {
        state.agents.get(id).is_some_and(|agent| agent.snapshot.agent_status() == AgentStatus::NeedsInput)
    };
    let waiting = Bout { corners: [Corner::Arriving; 2], ruling: Ruling::None };
    let round = state.arena.session(workspace).round.as_ref();
    let bout = round.map_or(waiting, |round| round.bout(asks));
    let asking = [0, 1, 2].map(|i| round.and_then(|round| round.roles[i].agent_id.as_deref()).is_some_and(asks));
    let (now, dt) = ui.input(|i| (i.time, i.time - show.last));
    show.last = now;
    let visible = ui.is_rect_visible(rect);

    if show.workspace.as_deref() != workspace {
        show.workspace = workspace.map(Arc::from);
        show.player = None;
    }
    if show.player.as_ref().is_some_and(|player| player.has_failed()) {
        state.arena.session_mut(workspace).sound_enabled = false;
        state.show_toast(Toast::warning("Audio playback is unavailable for Arena sounds"));
    }
    let session = state.arena.session_mut(workspace);
    let fight = session.fight.get_or_insert_with(Fight::lobby);
    let audible = session.sound_enabled && visible && !cfg!(test);
    let lobby = audible && session.round.is_none();
    let looping = lobby || (audible && theme == Theme::Atlantis);
    if !audible || looping != show.loop_audio || (!looping && now - show.last_sound >= AUDIO_IDLE.as_secs_f64()) {
        show.player = None;
    }
    show.loop_audio = looping;
    if looping && show.player.is_none() {
        let player = Arc::new(Effects::start());
        player.play(audio::ambience(theme));
        show.player = Some(player);
    }
    let before = (audible && !lobby).then(|| audio::Frame::capture(fight));
    if playful {
        crate::pane::scrub(rect);
    }
    if playful
        && let Some(art) = show.art.get()
        && let Some(pointer) = response.hover_pos().filter(|pointer| rect.contains(*pointer))
        && let Some((prop, x, lift)) =
            antics::prop_at(art, fight, pos2(view.left, view.top) + (pointer - rect.min) * ppp / zoom)
    {
        if antics::beckons(prop) {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            let _ = fight.click(prop, x, lift, theme);
        }
    }
    let mut idle = [Activity::default(), Activity::default()];
    let [a, b] = match &mut session.round {
        Some(round) => {
            let [a, b, _] = &mut round.roles;
            [&mut a.activity, &mut b.activity]
        }
        None => idle.each_mut(),
    };
    if !animates {
        fight.still(bout);
    } else if visible {
        fight.advance(dt as f32, bout, [a, b]);
        crate::motion::next_frame(&ctx);
    }
    if fight.is_lobby() {
        let sounds = fight.lobby_sounds(theme);
        if let Some(player) = &show.player {
            for sound in sounds {
                player.play(sound);
            }
        }
    } else if let Some(before) = before {
        before.play(fight, theme, art::set(theme).wet, |sample| {
            show.player.get_or_insert_with(|| Arc::new(Effects::start())).play(sample);
            show.last_sound = now;
            ctx.request_repaint_after(AUDIO_IDLE);
        });
    }

    let fight = session.fight.as_ref().expect("the fight is set above");
    let round = session.round.as_ref();
    let choices = [0, 1].map(|side| round.map_or(&session.choices[side], |round| &round.roles[side].choice));
    let names = fighter_names(&state.providers, choices);
    // Out of sight the duel stands still, and nobody waits for its end.
    let ruling = if visible && fight.in_suspense(bout.ruling) { Ruling::Deliberating } else { bout.ruling };
    let over = !visible || fight.is_over();
    let status = [0, 1, 2].map(|i| match round {
        Some(round) => status(round, i, asking[i], ruling, over, theme),
        None => (Tone::Neutral, String::new()),
    });
    let cards = std::array::from_fn(|side| {
        let choice = choices[side];
        let icon = Icon::for_provider(&choice.provider);
        let radius = show.art.get().map_or(0.0, |art| art.set.disc);
        let badge = (radius > 0.0 && !choice.provider.is_empty())
            .then(|| logo(&ctx, &mut show.badges[side], icon, (radius * 1.3) as u32))
            .flatten();
        stage::Card { name: names[side].clone(), status: status[side].1.clone(), badge }
    });
    response.widget_info(|| {
        let label = match fight.winner() {
            Some(winner) if fight.is_over() => format!("{} wins", cards[winner].name),
            None if fight.is_over() && ruling == Ruling::Tie => {
                format!("{} and {} tied", cards[0].name, cards[1].name)
            }
            _ => format!("{} against {}", cards[0].name, cards[1].name),
        };
        egui::WidgetInfo::labeled(Role::Image, true, label)
    });
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 0.0, stage::INK);
    if visible {
        if let Some(art) = show.art.get() {
            let judge = if asking[2] { "The judge needs you" } else { "The judge is thinking" };
            let notice = (bout.ruling == Ruling::Deliberating).then_some(judge);
            let unit = zoom / ppp;
            let origin = rect.min - vec2(0.0, view.top * unit);
            let mut canvas = canvas::Canvas::new(painter, origin, unit, view.left);
            stage::paint(&mut canvas, art, fight, view, &cards, notice);
        } else {
            super::widgets::paint_spinner(&painter, rect.center() - vec2(0.0, 10.0), 10.0, stage::CREAM, now);
            painter.text(
                rect.center() + vec2(0.0, 14.0),
                egui::Align2::CENTER_CENTER,
                "Loading scene…",
                ui_font(Weight::Regular, 12.0),
                stage::CREAM.gamma_multiply(0.8),
            );
        }
    }
    ctx.data_mut(|d| d.insert_temp(show_id(), show));
    Seen { names, ruling, status }
}

/// Theme-safe role colors for both fighters and the judge.
fn role_color(p: &Palette, index: usize) -> Color32 {
    [
        p.status_text(p.dot_running, p.surface1),
        p.status_text(p.dot_danger, p.surface1),
        p.foreground_muted,
    ][index]
}

/// The letter of a role on a disc in its theme colour.
pub(super) fn role_disc(ui: &mut Ui, p: &Palette, index: usize) {
    let color = role_color(p, index);
    let disc = ui_row(22.0);
    let (rect, _) = ui.allocate_exact_size(vec2(disc, disc), Sense::hover());
    let at = rect.center();
    let fill = if p.high_contrast || p.eink { Color32::TRANSPARENT } else { color.linear_multiply(0.16) };
    ui.painter().circle(at, disc * 0.5 - 1.0, fill, Stroke::new(1.5, color));
    let font = ui_font(Weight::SemiBold, 12.);
    ui.painter().text(at, egui::Align2::CENTER_CENTER, ["A", "B", "J"][index], font, p.foreground);
}

/// The letter of a role on a disc in its colour, and a title beside it.
fn role_title(ui: &mut Ui, p: &Palette, index: usize, title: &str) {
    role_disc(ui, p, index);
    ui.add_space(8.);
    let font = ui_font(Weight::SemiBold, 14.);
    let resp = ui.add(egui::Label::new(RichText::new(title).font(font.clone()).color(p.foreground)).truncate());
    if resp.hovered() {
        let full_w = super::widgets::cached_no_wrap_galley(ui.painter(), title, font, p.foreground).size().x;
        if full_w > resp.rect.width() + 1.0 {
            tooltip(resp, p, title, None);
        }
    }
}

/// Truncated muted label with a hover tooltip only when clipped.
fn truncated_muted(ui: &mut Ui, p: &Palette, text: &str) {
    let font = ui_font(Weight::Regular, 13.0);
    let resp = ui.add(egui::Label::new(muted(p, text)).truncate());
    if resp.hovered() {
        let full_w = super::widgets::cached_no_wrap_galley(ui.painter(), text, font, p.foreground_muted).size().x;
        if full_w > resp.rect.width() + 1.0 {
            tooltip(resp, p, text, None);
        }
    }
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    /// What a page takes above and below the picture before a round.
    const BESIDES: f32 = 356.;
    let p = state.palette;
    let ppp = ui.ctx().pixels_per_point();
    let room = ui.clip_rect().height();
    let stage_height = (room - BESIDES).clamp(room * 0.42, room * 0.62);
    let avail = ui.available_width();
    let show_viz = state.config.show_arena_visualizations();
    let (width, inset) = if show_viz {
        let zoom = |max_width: f32| frame_stage(page_column(avail, max_width), stage_height, ppp).0;
        // The picture is wider than a page only where that makes its pixels larger. The title and the
        // text start where they do elsewhere.
        let widest = zoom(f32::INFINITY);
        let width = if widest > zoom(PAGE_WIDTH) { (art::STAGE.x * widest / ppp).max(PAGE_WIDTH) } else { PAGE_WIDTH };
        let margin = |max_width: f32| ((avail - page_column(avail, max_width)) * 0.5).floor();
        (width, margin(PAGE_WIDTH) - margin(width))
    } else {
        (PAGE_WIDTH, 0.0)
    };
    let col_width = page_column(avail, PAGE_WIDTH);
    let round_exists = state.arena.session(state.selected_workspace_id.as_deref()).round.is_some();
    let inline_round_actions = !round_exists || col_width >= if show_viz { ui_row(460.0) } else { ui_row(360.0) };
    page(ui, "arena", width, |ui| {
        let purpose = if show_viz {
            "Two agents answer the same question. A third judges the duel."
        } else {
            "Compare two answers to the same question."
        };
        in_column(ui, inset, |ui| {
            page_header(ui, &p, TITLE, purpose, |ui| show_actions(ui, state, &p, inline_round_actions));
            if !inline_round_actions {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    show_round_actions(ui, state, &p);
                });
                ui.add_space(10.0);
            }
        });
        let seen = if state.config.show_arena_visualizations() {
            let seen = show_stage(ui, state, stage_height);
            ui.add_space(16.);
            Some(seen)
        } else {
            release(ui.ctx());
            None
        };
        in_column(ui, inset, |ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let session = state.arena.session(state.selected_workspace_id.as_deref());
            match &session.round {
                None => show_setup(ui, state),
                Some(round) => {
                    let opened = match &seen {
                        Some(seen) => show_round(ui, state, round, seen),
                        None => comparison::show(ui, state, round),
                    };
                    if let Some(id) = opened {
                        state.select_agent(id);
                    }
                }
            }
        });
    });
}

/// Lays out content `inset` points in from both sides.
fn in_column(ui: &mut Ui, inset: f32, content: impl FnOnce(&mut Ui)) {
    let column = ui.available_rect_before_wrap().shrink2(vec2(inset, 0.));
    ui.scope_builder(UiBuilder::new().max_rect(column), content);
}

/// Fixed-position visualization toggle, theme picker, and (when wide enough) round actions.
fn show_actions(ui: &mut Ui, state: &mut AppState, p: &Palette, include_round_actions: bool) {
    let workspace = state.selected_workspace_id.clone();
    let workspace = workspace.as_deref();
    let stop_confirm_id = Id::unique("arena-stop-confirm").with(workspace);
    let round_exists = state.arena.session(workspace).round.is_some();
    let round_active = state
        .arena
        .session(workspace)
        .round
        .as_ref()
        .is_some_and(Round::active);
    let confirming = round_active
        && ui.data(|d| d.get_temp::<bool>(stop_confirm_id).unwrap_or(false));
    if include_round_actions && confirming && ui.available_width() < ui_row(360.0) {
        if let Some(stop) = confirm_removal(ui, p, "Stop round") {
            ui.data_mut(|d| d.remove::<bool>(stop_confirm_id));
            if stop {
                for command in state.arena.stop_for(workspace) {
                    state.send_cmd(command);
                }
            }
        }
        return;
    }
    let zen = state.config.zen_mode;
    let show_viz = state.config.show_arena_visualizations();
    let (viz_icon, viz_tip) = if zen {
        (Icon::ImageOff, "Visualizations are off in Zen Mode")
    } else if show_viz {
        (Icon::Image, "Hide visualizations")
    } else {
        (Icon::ImageOff, "Show visualizations")
    };
    let viz_resp = ui
        .add_enabled_ui(!zen, |ui| IconButton::new(viz_icon, viz_tip).active(show_viz).show(ui, p))
        .inner;
    if zen {
        viz_resp.on_disabled_hover_ui(|ui| tooltip_text(ui, p, viz_tip, None));
    } else if viz_resp.clicked() {
        state.config.arena_visualizations = !state.config.arena_visualizations;
        state.config.save();
    }
    let show_viz = state.config.show_arena_visualizations();
    if show_viz {
        let theme = state.arena.theme();
        let scene_name = Theme::ALL.iter().find(|(value, _)| *value == theme).map_or("", |(_, label)| label);
        let style = SelectStyle {
            icon: Some(Icon::Palette),
            tooltip: "Arena scene",
            max_text_width: ui_row(120.0),
            menu_width: ui_row(170.0),
            ..Default::default()
        };
        // Narrow window fits icon only so actions never crowd the page title.
        let icon_only_below = if include_round_actions && round_exists { ui_row(380.0) } else { ui_row(300.0) };
        let label = if ui.available_width() < icon_only_below { "" } else { scene_name };
        let mut picked = None;
        let resp = select(ui, p, "arena-theme", label, style, |ui| {
            for (value, label) in Theme::ALL {
                if menu_row(ui, p, MenuRow { label, selected: value == theme, ..Default::default() }).clicked() {
                    picked = Some(value);
                }
            }
        });
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), format!("Arena scene: {scene_name}"))
        });
        if let Some(theme) = picked {
            state.arena.set_theme(theme);
        }
        let session = state.arena.session_mut(workspace);
        let (icon, tip) = if session.sound_enabled {
            (Icon::Volume2, "Mute arena sounds")
        } else {
            (Icon::VolumeX, "Unmute arena sounds")
        };
        if IconButton::new(icon, tip).active(session.sound_enabled).show(ui, p).clicked() {
            session.sound_enabled = !session.sound_enabled;
            session.remember_setup();
        }
    }
    if include_round_actions {
        show_round_actions(ui, state, p);
    }
}

/// Active/completed round actions (Stop round with confirmation, New round, Replay duel ending).
fn show_round_actions(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let workspace = state.selected_workspace_id.clone();
    let workspace = workspace.as_deref();
    let stop_confirm_id = Id::unique("arena-stop-confirm").with(workspace);
    let show_viz = state.config.show_arena_visualizations();
    let Some(round) = &state.arena.session(workspace).round else {
        ui.data_mut(|d| d.remove::<bool>(stop_confirm_id));
        return;
    };
    if round.active() {
        let confirming = ui.data(|d| d.get_temp::<bool>(stop_confirm_id).unwrap_or(false));
        if confirming {
            if let Some(stop) = confirm_removal(ui, p, "Stop round") {
                ui.data_mut(|d| d.remove::<bool>(stop_confirm_id));
                if stop {
                    for command in state.arena.stop_for(workspace) {
                        state.send_cmd(command);
                    }
                }
            }
        } else if TextButton::new(ButtonKind::Danger, "Stop round").show(ui, p).clicked() {
            ui.data_mut(|d| d.insert_temp(stop_confirm_id, true));
        }
        return;
    }
    ui.data_mut(|d| d.remove::<bool>(stop_confirm_id));
    let reset = TextButton::new(ButtonKind::Secondary, "New round").show(ui, p).clicked();
    let animates = state.config.animates_interface() && state.config.animation_effects.graph_and_arena;
    let session = state.arena.session_mut(workspace);
    let mut replay = false;
    if show_viz
        && let Some(fight) = session.fight.as_mut().filter(|fight| animates && fight.winner().is_some() && fight.is_over())
        && IconButton::new(Icon::RotateCcw, "Replay duel ending").show(ui, p).clicked()
    {
        fight.replay();
        replay = true;
    }
    if reset || replay {
        ui.ctx().data_mut(|d| {
            if let Some(mut show) = d.get_temp::<Show>(show_id()) {
                show.player = None;
                d.insert_temp(show_id(), show);
            }
        });
    }
    if reset {
        session.round = None;
        session.fight = None;
    }
}

/// Clears the active Arena round and replay state for the selected workspace.
pub(crate) fn reset_round(ctx: &egui::Context, state: &mut AppState) {
    let workspace = state.selected_workspace_id.clone();
    ctx.data_mut(|d| {
        if let Some(mut show) = d.get_temp::<Show>(show_id()) {
            show.player = None;
            d.insert_temp(show_id(), show);
        }
    });
    let session = state.arena.session_mut(workspace.as_deref());
    session.round = None;
    session.fight = None;
}

/// Replays the finished Arena duel end for the selected workspace, if eligible.
pub(crate) fn replay_round(ctx: &egui::Context, state: &mut AppState) -> Result<(), &'static str> {
    if !state.config.show_arena_visualizations() {
        return Err("Arena visualizations are off.");
    }
    let animates = state.config.animates_interface() && state.config.animation_effects.graph_and_arena;
    if !animates {
        return Err("Arena animations are off.");
    }
    let workspace = state.selected_workspace_id.clone();
    let session = state.arena.session_mut(workspace.as_deref());
    let fight = session
        .fight
        .as_mut()
        .filter(|fight| fight.winner().is_some() && fight.is_over())
        .ok_or("No finished Arena duel is ready to replay.")?;
    fight.replay();
    ctx.data_mut(|d| {
        if let Some(mut show) = d.get_temp::<Show>(show_id()) {
            show.player = None;
            d.insert_temp(show_id(), show);
        }
    });
    Ok(())
}

/// Two cards of one height side by side under the fighters (stacked when narrow).
fn show_sides(ui: &mut Ui, p: &Palette, mut content: impl FnMut(&mut Ui, usize)) {
    if ui.available_width() >= 610. {
        ui.spacing_mut().item_spacing.x = GAP;
        let id = ui.scope_id().with("arena_sides");
        let height: f32 = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        let mut tallest = 0.0_f32;
        ui.columns(2, |cols| {
            for (side, ui) in cols.iter_mut().enumerate() {
                // The layout of a column stretches its texts.
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    card(ui, p, |ui| {
                        ui.set_min_height(height);
                        tallest = tallest.max(ui.scope(|ui| content(ui, side)).response.rect.height());
                    });
                });
            }
        });
        if (tallest - height).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(id, tallest));
            ui.ctx().request_discard("the cards of the arena take the height of the taller one");
            ui.ctx().request_repaint();
        }
    } else {
        card(ui, p, |ui| content(ui, 0));
        ui.add_space(GAP);
        card(ui, p, |ui| content(ui, 1));
    }
}

/// Compact model preset selector reusing the shared quota and benchmark ranking helpers.
/// Benchmark candidate pools are computed lazily only while the popup menu is open.
fn show_arena_presets(ui: &mut Ui, p: &Palette, state: &mut AppState, selected: Option<&str>) {
    let style = SelectStyle {
        icon: Some(Icon::Sparkles),
        tooltip: "Apply a model preset to Agent A, Agent B, and Judge",
        max_text_width: ui_row(96.0),
        menu_width: ui_row(320.0),
        ..Default::default()
    };
    let mut picked: Option<[ModelChoice; 3]> = None;
    let label = if ui.available_width() < ui_row(160.0) { "" } else { "Presets" };
    let resp = select(ui, p, "arena-presets", label, style, |ui| {
        let eligible = model_picker::eligible_providers(&state.providers, &state.subscriptions);
        let store = crate::benchmarks::current();
        let pools = model_picker::ranked_pools(&store, &eligible.providers);
        let current_first = state.arena.session(selected).choices[0].provider.clone();
        if !pools.is_empty() {
            let mut any_ranked = false;
            for (icon, title, value) in [(Icon::Star, "Highest quality", false), (Icon::Wallet, "Best value", true)] {
                if let Ok((worker, other)) = pools.pick(value)
                    && let Some(first) = worker.or(other)
                {
                    any_ranked = true;
                    let choice_of = |c: crate::benchmarks::Candidate<'_>| ModelChoice {
                        provider: c.provider.into(),
                        model: Some(c.id.into()),
                        thinking_option_id: None,
                    };
                    let a = choice_of(first);
                    let b = other
                        .filter(|o| o.provider != first.provider || o.id != first.id)
                        .map(choice_of)
                        .unwrap_or_else(|| a.clone());
                    let judge = other.map(choice_of).unwrap_or_else(|| a.clone());
                    let name = |choice: &ModelChoice| {
                        let id = choice.model.as_deref().unwrap_or_default();
                        model_name(&state.providers, &choice.provider, id).into_owned()
                    };
                    let mut detail = name(&a);
                    if a != b {
                        detail = format!("{detail}, {}", name(&b));
                    }
                    let row = MenuRow {
                        icon: Some(icon),
                        label: title,
                        detail: &detail,
                        detail_at_edge: true,
                        ..Default::default()
                    };
                    if menu_row(ui, p, row).clicked() {
                        picked = Some([a, b, judge]);
                    }
                }
            }
            if any_ranked {
                menu_separator(ui, p);
            }
        }
        if let Some(first) = eligible.providers.first() {
            let second = model_picker::alternate_provider(&eligible.providers, &first.provider, "codex")
                .unwrap_or(&first.provider);
            let judge = model_picker::alternate_provider(&eligible.providers, second, "gemini")
                .filter(|id| *id != first.provider)
                .unwrap_or(&first.provider);
            let make = |id: &str| ModelChoice {
                provider: id.into(),
                model: None,
                thinking_option_id: None,
            };
            if eligible.providers.len() > 1 {
                let row = MenuRow {
                    icon: Some(Icon::GitFork),
                    label: "Diverse mix",
                    detail: "Different providers",
                    detail_at_edge: true,
                    ..Default::default()
                };
                if menu_row(ui, p, row).clicked() {
                    picked = Some([make(&first.provider), make(second), make(judge)]);
                }
            }
            let row = MenuRow {
                icon: Some(Icon::Copy),
                label: "Same provider",
                detail: "All three roles",
                detail_at_edge: true,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                let id = if current_first.is_empty() { first.provider.as_str() } else { current_first.as_str() };
                let c = make(id);
                picked = Some([c.clone(), c.clone(), c]);
            }
        }
    });
    resp.widget_info(|| egui::WidgetInfo::labeled(Role::ComboBox, ui.is_enabled(), "Arena model presets"));
    if let Some(choices) = picked {
        let session = state.arena.session_mut(selected);
        session.choices = choices;
        session.remember_setup();
    }
}

/// Framed card picker for a fighter slot (role title + shared provider/model/effort fields).
fn show_contestant_card(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    choice: &mut ModelChoice,
    index: usize,
) -> bool {
    model_picker::ensure_default_provider(choice, providers, index);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.;
        role_title(ui, p, index, ROLES[index]);
    });
    ui.add_space(10.);
    let label = |ui: &mut Ui, text: &str| {
        ui.label(muted(p, text));
        ui.add_space(4.);
    };
    model_picker::show_fields(ui, p, providers, ("arena-role", index), choice, ROLES[index], &label)
}

/// Inline judge picker row sized to fit the composer bottom bar.
fn show_judge_inline(
    ui: &mut Ui,
    p: &Palette,
    providers: &[ProviderSnapshotEntry],
    choice: &mut ModelChoice,
    show_benchmark: bool,
) -> bool {
    model_picker::ensure_default_provider(choice, providers, 2);
    ui.spacing_mut().item_spacing.x = 0.;
    role_title(ui, p, 2, ROLES[2]);
    ui.add_space(8.);
    model_picker::show_inline(ui, p, providers, ("arena-role", 2), choice, ROLES[2], show_benchmark)
}

fn show_setup(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let selected = state.selected_workspace_id.clone();
    let selected = selected.as_deref();
    if selected.is_none_or(|id| !state.arena.is_pinned_to(id)) {
        show_workspace_choice(ui, state, &p);
        ui.add_space(8.);
    }
    let id = Id::unique("arena-question").with(selected);
    let focused = ui.memory(|m| m.has_focus(id));
    let mut start = focused && take_send_key(ui, state.config.send_shortcut);
    let session = state.arena.session(selected);
    let lack = session.start_error(state);
    let asked = !session.prompt.trim().is_empty();
    let place = session.workspace.as_ref().and_then(|id| state.workspaces.get(id));
    let note = match place {
        Some(place) => format!("All three chats run in {} with your normal agent permissions.", place.title_across_projects()),
        None => "All three chats use your normal agent permissions.".to_owned(),
    };
    let AppState { arena, providers, config, .. } = state;
    let session = arena.session_mut(selected);
    let mut picked = false;
    if !config.show_arena_visualizations() {
        comparison::heading(ui, &p, "Question");
    }
    composer_frame(&p, focused, config.density.composer_pad_v()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        composer_text_well(ui, &p, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0)).show(ui, |ui| {
                let font = egui::FontId::proportional(config.content_font_size);
                let area = egui::ScrollArea::vertical().id_salt(id).max_height(message_box_height(ui, font.size));
                let hint = "What should the agents answer?";
                area.show(ui, |ui| message_editor(ui, &p, &mut session.prompt, id, font, hint, 2));
            });
        });
        ui.add_space(8.);
        let avail = ui.available_width();
        let row_h = DISC.max(ui_row(CONTROL_HEIGHT));
        if avail < 420.0 {
            let (judge_bar, _) = ui.allocate_exact_size(vec2(avail, row_h), Sense::hover());
            let row = judge_bar.with_min_x((judge_bar.left() + 8.).min(judge_bar.right()));
            let layout = Layout::left_to_right(Align::Center);
            let mut line = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
            line.set_clip_rect(row.intersect(ui.clip_rect()));
            picked |= show_judge_inline(&mut line, &p, providers, &mut session.choices[2], false);
            ui.add_space(6.);
            let (bar, _) = ui.allocate_exact_size(vec2(avail, row_h), Sense::hover());
            let disc = pos2(bar.right() - DISC * 0.5, bar.center().y);
            let keys = config.send_shortcut.label();
            start |= send_disc(ui, &p, disc, id, lack.unwrap_or("Start round"), keys, lack.is_none());
        } else {
            let (bar, _) = ui.allocate_exact_size(vec2(avail, row_h), Sense::hover());
            let disc = pos2(bar.right() - DISC * 0.5, bar.center().y);
            let keys = config.send_shortcut.label();
            start |= send_disc(ui, &p, disc, id, lack.unwrap_or("Start round"), keys, lack.is_none());
            let row_left = (bar.left() + 8.).min(bar.right());
            let row_right = (bar.right() - DISC - 10.).max(row_left);
            let row = bar.with_min_x(row_left).with_max_x(row_right);
            let layout = Layout::left_to_right(Align::Center);
            let mut line = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
            line.set_clip_rect(row.intersect(ui.clip_rect()));
            picked |= show_judge_inline(&mut line, &p, providers, &mut session.choices[2], true);
        }
    });
    ui.add_space(GAP);
    show_sides(ui, &p, |ui, side| {
        picked |= show_contestant_card(ui, &p, providers, &mut session.choices[side], side);
    });
    if picked {
        session.remember_setup();
    }
    ui.add_space(GAP);
    // An empty question explains itself unless connected with zero available providers.
    let no_providers = matches!(state.connection, crate::state::ConnectionState::Connected(_))
        && !state.providers.iter().any(arena::available);
    let status_text = match lack.filter(|_| asked) {
        Some(lack) => muted(&p, lack).color(p.status_text(p.status_warning, p.surface0)),
        None if no_providers => {
            muted(&p, "No available providers. Enable a provider in Settings to start a round.")
                .color(p.status_text(p.status_warning, p.surface0))
        }
        None => muted(&p, note),
    };
    let has_presets = !model_picker::eligible_providers(&state.providers, &state.subscriptions)
        .providers
        .is_empty();
    if ui.available_width() < 420.0 {
        ui.add(egui::Label::new(status_text).wrap());
        if has_presets {
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                show_arena_presets(ui, &p, state, selected);
            });
        }
    } else if has_presets {
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            ui.spacing_mut().item_spacing.x = 10.0;
            show_arena_presets(ui, &p, state, selected);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_height(ui_row(CONTROL_HEIGHT));
                ui.add(egui::Label::new(status_text).wrap());
            });
        });
    } else {
        ui.add(egui::Label::new(status_text).wrap());
    }
    if start && lack.is_none() {
        arena::start(state);
        ui.ctx().request_repaint();
    }
}

/// Where the round takes place, for an arena that belongs to no workspace.
fn show_workspace_choice(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let mut current = state.arena.session(None).workspace.clone();
    let width = ui.available_width().min(ui_row(320.0));
    if super::workspace_picker::show(ui, state, p, "arena-workspace", width, &mut current, None) {
        state.arena.session_mut(None).workspace = current;
    }
}

/// The question with the verdict, and below it the two answers. Returns the chat to open.
fn show_round(ui: &mut Ui, state: &AppState, round: &Round, seen: &Seen) -> Option<String> {
    let p = &state.palette;
    let mut open = None;
    card(ui, p, |ui| {
        let font = egui::FontId::proportional(state.config.content_font_size);
        let area = egui::ScrollArea::vertical().id_salt("arena-asked").max_height(message_box_height(ui, font.size) * 0.5);
        area.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let question = RichText::new(&round.prompt).font(font).color(p.foreground);
            ui.add(egui::Label::new(question).wrap().selectable(true));
        });
        ui.add_space(10.);
        let judge = &round.roles[2];
        let (role, title) = match seen.ruling {
            Ruling::Winner(winner) => (winner, format!("{} wins", seen.names[winner])),
            Ruling::Tie => (2, "Both are spared".to_owned()),
            Ruling::NoContest => (2, "No contest".to_owned()),
            Ruling::None | Ruling::Deliberating => (2, ROLES[2].to_owned()),
        };
        let decided = !matches!(seen.ruling, Ruling::None | Ruling::Deliberating);
        let judge_choice = resolved_choice(state, judge);
        let who = model_line(&state.providers, &judge_choice, "");
        let unasked = round.roles[..2].iter().any(|role| matches!(role.stage, Stage::Failed(_)));
        let line = match &judge.stage {
            Stage::Answer(_) if decided && !who.is_empty() => format!("judged by {who}"),
            _ if unasked => String::new(),
            _ => who,
        };
        let status = (!decided).then_some(&seen.status[2]);
        open = role_row(ui, state, judge, 2, (role, &title), &line, status);
        if decided {
            match &judge.stage {
                Stage::Answer(answer) => show_reply(ui, state, judge, arena::opinion(answer)),
                Stage::Failed(error) => show_failure(ui, p, error, round.stopped || unasked),
                _ => {}
            }
        }
    });
    ui.add_space(GAP);
    show_sides(ui, p, |ui, side| {
        let role = &round.roles[side];
        let name = &seen.names[side];
        let choice = resolved_choice(state, role);
        let line = model_line(&state.providers, &choice, name);
        if let Some(id) = role_row(ui, state, role, side, (side, name), &line, Some(&seen.status[side])) {
            open = Some(id);
        }
        match &role.stage {
            Stage::Answer(answer) => show_reply(ui, state, role, answer),
            Stage::Failed(error) if !round.stopped => show_failure(ui, p, error, false),
            _ => {}
        }
    });
    open
}

/// Resolves a participant's effective model and thinking option from its live agent snapshot when available.
fn resolved_choice(state: &AppState, role: &Participant) -> ModelChoice {
    let mut choice = role.choice.clone();
    if let Some(agent) = role.agent_id.as_ref().and_then(|id| state.agents.get(id)) {
        choice.model = agent.snapshot.model.clone().or(choice.model);
        choice.thinking_option_id = agent
            .snapshot
            .effective_thinking_option_id
            .clone()
            .or_else(|| agent.snapshot.thinking_option_id.clone())
            .or(choice.thinking_option_id);
    }
    choice
}

/// The provider, model, and effort of a role, omitting duplicates of `name`.
fn model_line(providers: &[ProviderSnapshotEntry], choice: &ModelChoice, name: &str) -> String {
    model_picker::summary_line(providers, choice, name)
}

/// Who it is and what it runs, and on the right its status and its chat. Returns the chat to open.
/// `role_index` (0 = Agent A, 1 = Agent B, 2 = Judge) salts child widget IDs so Judge's winner disc
/// never collides with a fighter's card when cards are stacked vertically.
fn role_row(
    ui: &mut Ui,
    state: &AppState,
    role: &Participant,
    role_index: usize,
    (letter, title): (usize, &str),
    line: &str,
    status: Option<&Status>,
) -> Option<String> {
    let p = &state.palette;
    let chat = role.agent_id.as_ref().filter(|id| state.agents.contains_key(*id));
    let width = ui.available_width();
    let show_status_badge = |ui: &mut Ui, tone: Tone, text: &str| {
        badge(ui, p, tone, text).widget_info(|| {
            egui::WidgetInfo::labeled(Role::Label, ui.is_enabled(), format!("{title}, {text}"))
        });
    };
    if width < ui_row(360.0) && status.is_some() && chat.is_some() {
        let size = vec2(width, ui_row(CONTROL_HEIGHT));
        let (top, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut right = ui.new_child(UiBuilder::new().id_salt(("arena-row-status", role_index)).max_rect(top).layout(Layout::right_to_left(Align::Center)));
        if let Some((tone, text)) = status {
            show_status_badge(&mut right, *tone, text);
        }
        let rest = top.with_max_x((right.min_rect().left() - 8.).max(top.left()));
        let mut left = ui.new_child(UiBuilder::new().id_salt(("arena-row-title", role_index)).max_rect(rest).layout(Layout::left_to_right(Align::Center)));
        left.set_clip_rect(rest.intersect(ui.clip_rect()));
        left.spacing_mut().item_spacing.x = 0.;
        role_title(&mut left, p, letter, title);

        ui.add_space(4.);
        let (bottom, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut actions = ui.new_child(UiBuilder::new().id_salt(("arena-row-open", role_index)).max_rect(bottom).layout(Layout::right_to_left(Align::Center)));
        let open = chat.filter(|_| TextButton::new(ButtonKind::Ghost, "Open chat").show(&mut actions, p).clicked());
        if !line.is_empty() {
            let meta_rect = bottom.with_max_x((actions.min_rect().left() - 8.).max(bottom.left()));
            let mut meta = ui.new_child(UiBuilder::new().id_salt(("arena-row-meta", role_index)).max_rect(meta_rect).layout(Layout::left_to_right(Align::Center)));
            meta.set_clip_rect(meta_rect.intersect(ui.clip_rect()));
            truncated_muted(&mut meta, p, line);
        }
        return open.cloned();
    }
    let size = vec2(width, ui_row(CONTROL_HEIGHT));
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let layout = Layout::right_to_left(Align::Center);
    let mut right = ui.new_child(UiBuilder::new().id_salt(("arena-row-end", role_index)).max_rect(row).layout(layout));
    right.spacing_mut().item_spacing.x = 8.;
    let open = chat.filter(|_| TextButton::new(ButtonKind::Ghost, "Open chat").show(&mut right, p).clicked());
    if let Some((tone, text)) = status {
        show_status_badge(&mut right, *tone, text);
    }
    let rest = row.with_max_x((right.min_rect().left() - 10.).max(row.left()));
    let layout = Layout::left_to_right(Align::Center);
    let mut left = ui.new_child(UiBuilder::new().id_salt(("arena-row-start", role_index)).max_rect(rest).layout(layout));
    left.set_clip_rect(rest.intersect(ui.clip_rect()));
    left.spacing_mut().item_spacing.x = 0.;
    role_title(&mut left, p, letter, title);
    let mut showed_inline_line = false;
    if !line.is_empty() && left.available_width() > 60. {
        left.add_space(10.);
        truncated_muted(&mut left, p, line);
        showed_inline_line = true;
    }
    if !line.is_empty() && !showed_inline_line {
        ui.add_space(2.0);
        let sub = if let Some(rest) = line.strip_prefix("judged by ") {
            format!("Judged by {rest}")
        } else {
            line.to_owned()
        };
        truncated_muted(ui, p, &sub);
    }
    open.cloned()
}

fn show_failure(ui: &mut Ui, p: &Palette, error: &str, expected: bool) {
    ui.add_space(8.);
    let color = if expected { p.foreground_muted } else { p.status_text(p.status_danger, p.surface1) };
    ui.add(egui::Label::new(muted(p, error).color(color)).wrap().selectable(true));
}

/// What a long reply shows before it is unfolded: its first paragraph, without headings above it.
fn lead(text: &str) -> &str {
    /// A reply this short needs no folding, in bytes.
    const SHORT: usize = 240;
    if text.len() <= SHORT {
        return text;
    }
    let mut rest = text;
    while rest.starts_with('#') {
        let Some((_, below)) = rest.split_once('\n') else { return text };
        rest = below.trim_start();
    }
    // "Here is my answer:" is no answer yet.
    let mut ends = rest.match_indices("\n\n").map(|(at, _)| rest[..at].trim_end());
    ends.find(|part| !part.ends_with(':')).unwrap_or(rest)
}

/// A reply that shows its start until it is unfolded.
fn show_reply(ui: &mut Ui, state: &AppState, role: &Participant, text: &str) {
    show_reply_labeled(ui, state, role, text, None);
}

/// Bounds a folded markdown slice to avoid parsing multi-kilobyte single-paragraph responses every frame.
fn preview_cap(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let end = text.floor_char_boundary(max_bytes);
    &text[..end]
}

fn show_reply_labeled(ui: &mut Ui, state: &AppState, role: &Participant, text: &str, name: Option<&str>) {
    /// Longer lines are hard to read.
    const WIDEST: f32 = 820.;
    /// Maximum folded markdown bytes laid out per frame (well past the 130 px clip).
    const FOLDED_BYTES_CAP: usize = 2048;
    let folded = ui_row(130.0);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let p = &state.palette;
    ui.add_space(8.);
    let id = Id::unique("arena-reply").with(&role.agent_id).with(name);
    let unfolded = ui.data(|d| d.get_temp(id).unwrap_or(false));
    let shown = if unfolded { text } else { preview_cap(lead(text), FOLDED_BYTES_CAP) };
    let start = ui.cursor().min;
    let width = ui.available_width();
    let room = Rect::from_min_size(start, vec2(width.min(WIDEST), f32::INFINITY));
    let view = Rect::from_min_size(start, vec2(width, folded));
    let mut reply = ui.new_child(UiBuilder::new().id_salt(id).max_rect(room));
    if !unfolded {
        reply.set_clip_rect(view.expand(4.).intersect(ui.clip_rect()));
    }
    let style = crate::markdown::MdStyle {
        font_size: state.config.content_font_size,
        code_font_size: state.config.code_font_size,
        muted: false,
    };
    super::timeline::show_markdown(&mut reply, p, shown, style, None);
    let full = reply.min_rect().height();
    let is_cut = !unfolded && full > folded;
    ui.allocate_exact_size(vec2(width, if is_cut { folded } else { full }), Sense::hover());
    if is_cut {
        let fade_bg = if p.win2k || p.nextstep {
            let bg = ui.stack().bg_color();
            if bg == Color32::TRANSPARENT { p.on_face().surface0 } else { bg }
        } else {
            p.surface1
        };
        paint_edge_fade(ui, view.with_max_y(view.bottom() + 4.), egui::Direction::BottomUp, full - folded, fade_bg);
    }
    if !unfolded && !is_cut && shown.len() == text.len() {
        return;
    }
    ui.add_space(4.);
    let (row, _) = ui.allocate_exact_size(vec2(width, ui_row(CONTROL_HEIGHT)), Sense::hover());
    // Align button icon with reply start.
    let mut line = ui.new_child(UiBuilder::new().id_salt(id.with("fold")).max_rect(row.with_min_x(row.left() - 8.)));
    let (icon, label) = if unfolded { (Icon::ListChevronsDownUp, "Show less") } else { (Icon::ListChevronsUpDown, "Show all") };
    let named = name.map(|name| {
        let action = if unfolded { "Collapse" } else { "Read full" };
        format!("{action} {name}")
    });
    if TextButton::new(ButtonKind::Ghost, named.as_deref().unwrap_or(label)).icon(icon).show(&mut line, p).clicked() {
        ui.data_mut(|d| d.insert_temp(id, !unfolded));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_is_opt_in_for_each_arena() {
        for width in [340.0, 980.0] {
            let (ctx, mut state) = super::super::tests::test_ctx_and_state();
            ctx.enable_accesskit();
            state.selected_workspace_id = Some("first".into());
            state.arena.open_in_workspace(Some("first"));
            state.arena.open_in_workspace(Some("second"));
            let frame = |state: &mut AppState, events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 900.))),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| show(ui, state));
                let update = output.platform_output.accesskit_update.take().unwrap();
                output.drop_without_applying_deltas();
                update
            };
            assert!(!state.arena.session(Some("first")).sound_enabled);
            for (tip, enabled) in [("Unmute arena sounds", true), ("Mute arena sounds", false)] {
                let update = frame(&mut state, vec![]);
                let (_, node) = update.nodes.iter().find(|(_, node)| node.label() == Some(tip)).expect(tip);
                let rect = node.bounds().unwrap();
                let pos = pos2((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5);
                frame(&mut state, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(&mut state, vec![egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                    }]);
                }
                assert_eq!(state.arena.session(Some("first")).sound_enabled, enabled);
                assert!(!state.arena.session(Some("second")).sound_enabled);
            }
        }
    }

    #[test]
    fn setup_shows_the_question_and_every_role_at_both_widths() {
        for width in [340., 980.] {
            let (ctx, mut state) = super::super::tests::test_ctx_and_state();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 1100.),
                )),
                ..Default::default()
            };
            ctx.run_ui(input.clone(), |ui| show(ui, &mut state))
                .textures_delta
                .clear();
            let mut output = ctx.run_ui(input, |ui| show(ui, &mut state));
            output.textures_delta.clear();
            let mut previous = 0.;
            for label in ["Agent Arena", "What should the agents answer?", "Judge", "Agent A", "Agent B"] {
                let text = output
                    .shapes
                    .iter()
                    .find_map(|item| match &item.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => Some(text),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {width}"));
                assert!(
                    text.pos.y > 0. && text.pos.x + text.galley.size().x <= width,
                    "{label} at {width}"
                );
                // Both agents share a row where the page is wide.
                assert!(text.pos.y > previous || (label == "Agent B" && width > 600.), "{label} at {width}");
                previous = text.pos.y;
            }
            for item in &output.shapes {
                if let egui::Shape::Text(text) = &item.shape {
                    let right = text.pos.x + text.galley.size().x;
                    assert!(right <= width - 16., "{} ends at {right} of {width}", text.galley.text());
                }
            }
        }
    }

    #[test]
    fn fighters_of_one_provider_have_different_names() {
        let choice = |provider: &str, model: Option<&str>| ModelChoice {
            provider: provider.into(),
            model: model.map(Into::into),
            thinking_option_id: None,
        };
        let names = |a: ModelChoice, b: ModelChoice| fighter_names(&[], [&a, &b]);
        let [a, b] = names(choice("claude", None), choice("codex", None));
        assert!(a != b && !a.is_empty());
        assert_eq!(names(choice("claude", Some("opus")), choice("claude", Some("sonnet"))), ["opus", "sonnet"]);
        let [a, b] = names(choice("claude", Some("opus")), choice("claude", Some("opus")));
        assert!(a.ends_with(" A") && b.ends_with(" B") && a[..a.len() - 1] == b[..b.len() - 1]);
        assert_eq!(names(choice("", None), choice("claude", None)), [ROLES[0], ROLES[1]]);
    }

    /// Shows the arena for `seconds` and returns the texts of the last frame.
    fn watch(ctx: &egui::Context, state: &mut AppState, clock: &mut f64, seconds: f64) -> Vec<String> {
        let mut texts = Vec::new();
        let end = *clock + seconds;
        while *clock < end {
            *clock += 1.0 / 30.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 900.))),
                time: Some(*clock),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, state));
            output.textures_delta.clear();
            texts = output
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        texts
    }

    /// An arena in the workspace "ws" with one provider and a question.
    fn arena_with_a_question() -> (egui::Context, AppState) {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.providers.push(ProviderSnapshotEntry { provider: "claude".into(), ..Default::default() });
        let workspace = crate::protocol::WorkspaceDescriptor {
            id: "ws".into(),
            workspace_directory: Some("/repo".into()),
            ..Default::default()
        };
        state.workspaces.insert("ws".into(), workspace);
        state.selected_workspace_id = Some("ws".into());
        state.arena.open_in_workspace(Some("ws"));
        state.arena.session_mut(Some("ws")).prompt = "Which queue?".into();
        (ctx, state)
    }

    #[test]
    fn a_picked_provider_is_there_in_the_next_arena() {
        let (ctx, mut state) = arena_with_a_question();
        state.providers.push(ProviderSnapshotEntry { provider: "codex".into(), ..Default::default() });
        let frame = |state: &mut AppState, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 1100.))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, state));
            output.textures_delta.clear();
            output.shapes
        };
        // The last text of a name is the one in the menu, which is painted above the page.
        let click = |state: &mut AppState, name: &str| {
            frame(state, vec![]);
            let shapes = frame(state, vec![]);
            let pos = shapes.iter().rev().find_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            });
            let pos = pos.unwrap_or_else(|| panic!("missing {name}"));
            frame(state, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let button = egui::PointerButton::Primary;
                frame(state, vec![egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() }]);
            }
        };
        frame(&mut state, vec![]);
        let providers = |state: &AppState, id| state.arena.session(Some(id)).choices.clone().map(|choice| choice.provider);
        assert_eq!(providers(&state, "ws"), ["claude", "codex", "claude"]);
        // Defaults that nobody picked are not kept.
        assert!(crate::session::recall::<serde_json::Value>(arena::SETUP_KEY).is_none());

        click(&mut state, "Codex");
        click(&mut state, "Claude");
        assert_eq!(providers(&state, "ws"), ["claude", "claude", "claude"]);
        state.arena.open_in_workspace(Some("next"));
        assert_eq!(providers(&state, "next"), ["claude", "claude", "claude"]);
    }

    fn answer(state: &mut AppState, answers: [&str; 3]) {
        let round = state.arena.session_mut(Some("ws")).round.as_mut().unwrap();
        for ((index, role), answer) in round.roles.iter_mut().enumerate().zip(answers) {
            role.agent_id = Some(format!("agent {index}"));
            role.stage = Stage::Answer(answer.into());
        }
    }

    #[test]
    fn a_long_answer_shows_its_start_until_it_is_unfolded() {
        let (ctx, mut state) = arena_with_a_question();
        state.config.animate_interface = false;
        let mut clock = 0.0;
        watch(&ctx, &mut state, &mut clock, 0.1);
        arena::start(&mut state);
        let long = "One writer owns the file.\n\n".repeat(40);
        answer(&mut state, [&long, "Use shards.", "Winner: tie\n\nBoth hold."]);
        let mut frame = |events: Vec<egui::Event>| {
            clock += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 900.))),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, &mut state));
            output.textures_delta.clear();
            let find = |label: &str| {
                output.shapes.iter().find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos + vec2(4., 4.)),
                    _ => None,
                })
            };
            (find("Show all"), find("Show less"))
        };
        for _ in 0..3 {
            frame(Vec::new());
        }
        let (all, less) = frame(Vec::new());
        assert!(less.is_none());
        let at = all.expect("the long answer is folded");
        assert!(at.y < 900., "its button is on the page: {at:?}");
        for pressed in [true, false] {
            let click = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(vec![egui::Event::PointerMoved(at), click]);
        }
        frame(Vec::new());
        let (all, less) = frame(Vec::new());
        assert!(all.is_none() && less.is_some_and(|less| less.y > at.y + 200.), "{less:?}");
    }

    #[test]
    fn a_folded_reply_shows_its_first_paragraph() {
        let more = "\n\nAnd many more words. ".repeat(20);
        assert_eq!(lead(&format!("## Queue\n\nUse one writer.\nReally.{more}")), "Use one writer.\nReally.");
        assert_eq!(lead(&format!("My answer:\n\nUse shards.{more}")), "My answer:\n\nUse shards.");
        assert_eq!(lead("## Queue\n\nUse one writer."), "## Queue\n\nUse one writer.", "a short one is whole");
        let heading = "#".repeat(300);
        assert_eq!(lead(&heading), heading);
    }

    #[test]
    fn the_cards_of_a_round_stay_inside_the_page() {
        for width in [340., 1000.] {
            let (ctx, mut state) = arena_with_a_question();
            state.config.animate_interface = false;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 900.))), ..Default::default() };
            ctx.run_ui(input.clone(), |ui| show(ui, &mut state)).textures_delta.clear();
            arena::start(&mut state);
            let long = "One writer owns the file.\n\n".repeat(40);
            answer(&mut state, [&long, &long, "Winner: A\n\nIt holds."]);
            let mut output = ctx.run_ui(input, |ui| show(ui, &mut state));
            output.textures_delta.clear();
            let border = state.palette.border;
            let cards: Vec<_> = output.shapes.iter().filter_map(|item| match &item.shape {
                egui::Shape::Rect(card) if card.stroke.color == border && card.rect.width() > 200. => Some(card.rect),
                _ => None,
            }).collect();
            assert_eq!(cards.len(), 3, "{cards:?}");
            let (left, right) = (cards[0].left(), cards[0].right());
            assert!(cards.iter().all(|card| card.left() >= left - 0.1 && card.right() <= right + 0.1), "{cards:?} at {width}");
        }
    }

    #[test]
    fn a_stopped_round_is_no_failure_and_a_finished_one_has_no_open_ends() {
        let (_, mut state) = arena_with_a_question();
        state.arena.session_mut(Some("ws")).choices = std::array::from_fn(|_| ModelChoice {
            provider: "claude".into(),
            model: None,
            thinking_option_id: None,
        });
        arena::start(&mut state);
        let words = |state: &AppState, index: usize, ruling: Ruling, over: bool| {
            let round = state.arena.session(Some("ws")).round.as_ref().unwrap();
            status(round, index, false, ruling, over, Theme::Pirates).1
        };
        assert_eq!(words(&state, 0, Ruling::None, false), "Starting");
        assert_eq!(words(&state, 2, Ruling::None, false), "Waits for both answers");
        answer(&mut state, ["a", "b", "Winner: A"]);
        assert_eq!([0, 1, 2].map(|i| words(&state, i, Ruling::Deliberating, false)), ["Answer ready", "Answer ready", "Has decided"]);
        assert_eq!([0, 1].map(|i| words(&state, i, Ruling::Winner(0), true)), ["Champion", "Shark bait"]);
        state.arena.session_mut(Some("ws")).round = None;
        arena::start(&mut state);
        state.arena.stop_for(Some("ws"));
        assert_eq!([0, 1, 2].map(|i| words(&state, i, Ruling::NoContest, true)), ["Stopped"; 3]);
    }

    #[test]
    fn a_round_is_fought_to_the_end_in_every_theme() {
        for (theme, _) in Theme::ALL {
            let (ctx, mut state) = arena_with_a_question();
            state.arena.set_theme(theme);
            let mut clock = 0.0;
            let setup = watch(&ctx, &mut state, &mut clock, 0.5);
            assert!(setup.iter().any(|text| text == "Agent A"));
            assert!(state.arena.session(Some("ws")).fight.as_ref().unwrap().is_lobby());

            arena::start(&mut state);
            answer(&mut state, ["Use one writer.", "Use shards.", "Winner: B\n\nIt scales."]);
            let told = |texts: &[String]| texts.iter().any(|text| text.contains("It scales.") || text == "Claude B wins");
            assert!(!told(&watch(&ctx, &mut state, &mut clock, 1.0)), "the picture tells the verdict first");
            assert!(told(&watch(&ctx, &mut state, &mut clock, 8.0)));
            assert_eq!(state.arena.session(Some("ws")).fight.as_ref().unwrap().winner(), Some(1));
            let texts = watch(&ctx, &mut state, &mut clock, 9.0);
            assert!(state.arena.session(Some("ws")).fight.as_ref().unwrap().is_over());
            for text in ["Claude B wins", "It scales.", "Use shards.", "Champion", art::set(theme).prey] {
                assert!(texts.iter().any(|shown| shown == text), "{text} in {texts:?}");
            }
            assert!(!texts.iter().any(|text| text.contains("Winner:")), "{texts:?}");

            release(&ctx);
            assert!(ctx.data(|d| d.get_temp::<Show>(show_id())).is_none());
        }
    }

    /// The nine secrets need these. They must be in the picture and not behind something else.
    #[test]
    fn every_theme_shows_all_there_is_to_find_in_a_narrow_window_too() {
        use crate::arena::fight::Prop;
        for (theme, _) in Theme::ALL {
            let ctx = egui::Context::default();
            let art = art::load(&ctx, theme);
            let art = art.get().unwrap();
            for (width, height) in [(308., 160.), (952., 340.), (1880., 860.)] {
                let (_, view) = frame_stage(width, height, 1.);
                let mut fight = Fight::lobby();
                let _ = fight.click(Prop::Floor, -128., 10., theme);
                let mut idle = [Activity::default(), Activity::default()];
                for _ in 0..180 {
                    fight.advance(1. / 60., Bout { corners: [Corner::Arriving; 2], ruling: Ruling::None }, idle.each_mut());
                }
                let mut found = Vec::new();
                for y in 0..view.height as u32 {
                    for x in 0..view.width as u32 {
                        let at = pos2(view.left + x as f32, view.top + y as f32);
                        found.extend(antics::prop_at(art, &fight, at).map(|(prop, ..)| prop));
                    }
                }
                let area = |prop: Prop| found.iter().filter(|other| **other == prop).count();
                for side in 0..2 {
                    assert!(area(Prop::Fighter(side)) > 900 && area(Prop::Beast(side)) > 900, "{theme:?} {width}");
                }
                for (prop, least) in [(Prop::Judge, 400), (Prop::Versus, 2000), (Prop::Lamp, 60), (Prop::Duck(1), 150), (Prop::Floor, 3000)] {
                    assert!(area(prop) > least, "{theme:?} {width} {prop:?}: {}", area(prop));
                }
                assert!(area(Prop::Disc(0)) + area(Prop::Disc(1)) > 150, "{theme:?} {width}");
            }
        }
    }

    #[test]
    fn clicks_play_with_the_stage_until_a_round_begins() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        let mut clock = 0.0;
        let mut stage = Rect::NOTHING;
        let frame = |state: &mut AppState, clock: &mut f64, events: Vec<egui::Event>| {
            *clock += 1.0 / 30.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000., 900.))),
                time: Some(*clock),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, state));
            output.textures_delta.clear();
            // The backdrop of the stage.
            let backdrop = output.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Rect(shape) if shape.fill == Color32::from_rgb(18, 12, 28) => Some(shape.rect),
                _ => None,
            });
            (output.platform_output.cursor_icon, backdrop.unwrap())
        };
        for _ in 0..3 {
            (_, stage) = frame(&mut state, &mut clock, Vec::new());
        }
        // The large letters are in the middle of the picture.
        let at = stage.center();
        let click = |state: &mut AppState, clock: &mut f64| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(state, clock, vec![egui::Event::PointerMoved(at)]);
            let (cursor, _) = frame(state, clock, vec![button(true)]);
            frame(state, clock, vec![button(false)]);
            cursor
        };
        let shouts = |state: &AppState| state.arena.session(None).fight.as_ref().unwrap().shouts.len();
        assert_eq!(click(&mut state, &mut clock), egui::CursorIcon::PointingHand);
        assert_eq!(shouts(&state), 1, "the letters make a noise");

        state.config.animate_interface = false;
        assert_ne!(click(&mut state, &mut clock), egui::CursorIcon::PointingHand);
        assert_eq!(shouts(&state), 0, "nothing moves without motion");
    }

    #[test]
    fn the_stage_takes_whole_pixels_and_keeps_its_floor() {
        for (width, height, ppp) in [(308., 500., 1.), (944., 340., 1.), (952., 530., 1.), (952., 530., 2.), (1880., 860., 1.), (700., 200., 1.5)] {
            let (zoom, view) = frame_stage(width, height, ppp);
            assert_eq!(zoom, zoom.round());
            assert!(view.width * zoom <= width * ppp && view.width <= art::STAGE.x);
            assert!(view.height * zoom <= (height * ppp).max(160.), "{width} {height} {ppp}");
            assert!(view.top >= 0.);
            assert_eq!(view.bottom(), art::STAGE.y, "the pit is cut off at {width} {height} {ppp}");
        }
    }

    #[test]
    fn opening_arena_pins_it_to_the_active_workspace() {
        let (ctx, mut state) = super::super::tests::test_ctx_and_state();
        for (id, name) in [("ws-a", "Alpha"), ("ws-b", "Beta")] {
            state.workspaces.insert(
                id.into(),
                crate::protocol::WorkspaceDescriptor {
                    id: id.into(),
                    name: name.into(),
                    workspace_directory: Some(format!("/{id}")),
                    ..Default::default()
                },
            );
        }
        state.selected_workspace_id = Some("ws-a".into());
        state.open_view(ActiveView::Arena);
        assert!(state.arena.is_pinned_to("ws-a"));
        assert!(!state.arena.is_pinned_to("ws-b"));
        let rail_width = |state: &AppState| {
            let mut width = 0.;
            let mut output = ctx.run_ui(Default::default(), |ui| width = rail(ui, state, 600.).width);
            output.textures_delta.clear();
            width
        };
        assert!(rail_width(&state) > 0.);

        state.selected_workspace_id = Some("ws-b".into());
        assert_eq!(rail_width(&state), 0.);

        state.selected_workspace_id = Some("ws-a".into());
        state.config.builtin_plugin_uis.agent_arena = false;
        assert_eq!(rail_width(&state), 0., "its tab goes when it is turned off");
        state.config.builtin_plugin_uis.agent_arena = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 900.))),
            ..Default::default()
        };
        let p = state.palette;
        let mut output = ctx.run_ui(input, |ui| {
            let tabs = rail(ui, &state, 600.);
            assert_eq!(show_rail(ui, &mut state, &p, 0., &tabs, 20.), tabs.width);
            show(ui, &mut state);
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
        assert!(texts.iter().any(|t| t.starts_with("All three chats run in Alpha")), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "Choose workspace"), "{texts:?}");
    }

    #[test]
    fn visualizations_toggle_hides_stage_stops_repaints_and_persists_through_zen_mode() {
        let (ctx, mut state) = arena_with_a_question();
        ctx.enable_accesskit();
        let mut clock = 0.0;
        let has_stage = |shapes: &[egui::epaint::ClippedShape]| {
            shapes.iter().any(|item| match &item.shape {
                egui::Shape::Rect(shape) => shape.fill == Color32::from_rgb(18, 12, 28),
                _ => false,
            })
        };
        let mut run = |state: &mut AppState, events: Vec<egui::Event>, step: f64| {
            clock += step;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 900.))),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, state));
            let update = output.platform_output.accesskit_update.take().unwrap();
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            let stage = has_stage(&output.shapes);
            output.drop_without_applying_deltas();
            (stage, delay, update)
        };

        // Default: visualizations on, stage painted, fight animation requests repaints.
        let (stage, delay, update) = run(&mut state, vec![], 1.0 / 30.0);
        assert!(state.config.arena_visualizations);
        assert!(stage, "stage should be painted by default");
        assert!(delay < Duration::from_secs(1), "stage animation should request repaints: {delay:?}");

        // Click "Hide visualizations" button.
        let (_, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Hide visualizations"))
            .expect("Hide visualizations button");
        assert!(!node.is_disabled());
        let rect = node.bounds().unwrap();
        let pos = pos2((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5);
        run(&mut state, vec![egui::Event::PointerMoved(pos)], 1.0 / 30.0);
        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                1.0 / 30.0,
            );
        }
        assert!(!state.config.arena_visualizations);
        assert!(ctx.data(|d| d.get_temp::<Show>(show_id())).is_none());

        // Move pointer away and let hover/layout settle: stage stays hidden and no continuous repaints occur.
        run(&mut state, vec![egui::Event::PointerMoved(pos2(0.0, 0.0))], 0.1);
        for _ in 0..15 {
            run(&mut state, vec![], 0.1);
        }
        let (stage, delay, update) = run(&mut state, vec![], 0.1);
        assert!(!stage, "stage must not paint when visualizations are off");
        assert_eq!(delay, Duration::MAX, "no continuous repaints when visualizations are off");
        let (_, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Show visualizations"))
            .expect("Show visualizations button");
        assert!(!node.is_disabled());

        // Click "Show visualizations" to turn them back on.
        let rect = node.bounds().unwrap();
        let pos = pos2((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5);
        run(&mut state, vec![egui::Event::PointerMoved(pos)], 1.0 / 30.0);
        for pressed in [true, false] {
            run(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
                1.0 / 30.0,
            );
        }
        assert!(state.config.arena_visualizations);
        let (stage, _, _) = run(&mut state, vec![], 1.0 / 30.0);
        assert!(stage, "stage should return when visualizations are re-enabled");

        // Zen Mode hides visualizations without mutating the saved preference and disables the toggle.
        state.config.zen_mode = true;
        run(&mut state, vec![egui::Event::PointerMoved(pos2(0.0, 0.0))], 0.1);
        for _ in 0..15 {
            run(&mut state, vec![], 0.1);
        }
        let (stage, delay, update) = run(&mut state, vec![], 0.1);
        assert!(state.config.arena_visualizations, "Zen Mode must not mutate saved preference");
        assert!(!state.config.show_arena_visualizations());
        assert!(!stage, "stage must be hidden in Zen Mode");
        assert_eq!(delay, Duration::MAX, "no continuous repaints in Zen Mode");
        assert!(ctx.data(|d| d.get_temp::<Show>(show_id())).is_none());
        let (_, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Visualizations are off in Zen Mode"))
            .expect("disabled Zen Mode toggle");
        assert!(node.is_disabled());

        // Turning Zen Mode off restores visualizations automatically.
        state.config.zen_mode = false;
        let (stage, _, _) = run(&mut state, vec![], 1.0 / 30.0);
        assert!(state.config.show_arena_visualizations());
        assert!(stage, "stage should return when Zen Mode turns off");
    }

    #[test]
    fn round_without_visualizations_shows_verdict_immediately_without_repaints() {
        let (ctx, mut state) = arena_with_a_question();
        state.config.arena_visualizations = false;
        ctx.enable_accesskit();
        let mut clock = 0.0;
        let mut run = |state: &mut AppState, width: f32| {
            clock += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 900.))),
                time: Some(clock),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| show(ui, state));
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            let has_stage = output.shapes.iter().any(|item| match &item.shape {
                egui::Shape::Rect(shape) => shape.fill == Color32::from_rgb(18, 12, 28),
                _ => false,
            });
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            let accessibility = output.platform_output.accesskit_update.take().unwrap();
            output.drop_without_applying_deltas();
            (has_stage, delay, texts, accessibility)
        };

        // Populate default choices via setup frame, then start a round and supply answers + verdict.
        run(&mut state, 980.);
        arena::start(&mut state);
        let (_, _, texts, _) = run(&mut state, 980.);
        assert!(texts.iter().any(|text| text == "Waiting for both answers"));
        assert_eq!(texts.iter().filter(|text| text.as_str() == "Starting").count(), 2);
        assert!(!texts.iter().any(|text| text.contains("tokens")));

        answer(&mut state, ["Use one writer.", "Use shards.", "Winner: B\n\nIt scales."]);
        let round = state.arena.session_mut(Some("ws")).round.as_mut().unwrap();
        round.roles[1].usage = Some(crate::protocol::AgentUsage {
            output_tokens: Some(34),
            ..Default::default()
        });
        let (has_stage, _, texts, accessibility) = run(&mut state, 980.);
        assert!(!has_stage, "stage must not paint when visualizations are off");
        assert!(ctx.data(|d| d.get_temp::<Show>(show_id())).is_none());
        for expected in ["Answer B wins", "It scales.", "Use shards.", "Complete", "Question"] {
            assert!(texts.iter().any(|shown| shown == expected), "{expected} in {texts:?}");
        }
        for expected in ["Answer A, Complete", "Answer B, Complete"] {
            assert!(accessibility.nodes.iter().any(|(_, node)| {
                node.role() == egui::accesskit::Role::Label && node.value() == Some(expected)
            }), "missing accessible answer status {expected}");
        }
        assert!(texts.iter().any(|text| text.ends_with("34 output tokens")));
        assert!(!texts.iter().any(|text| text.contains("input tokens") || text.contains("USD")));
        // After layout settles, no continuous fight repaints are requested.
        for _ in 0..5 {
            run(&mut state, 980.);
        }
        let (has_stage, delay, _, _) = run(&mut state, 980.);
        assert!(!has_stage, "stage must stay hidden");
        assert_eq!(delay, Duration::MAX, "no continuous fight repaints when visualizations are off");

        for (reply, verdict, explanation) in [
            ("Winner: tie\n\nBoth work.", "Tie", "Both work."),
            ("Each option fits a different workload.", "No clear verdict", "Each option fits a different workload."),
        ] {
            answer(&mut state, ["Use one writer.", "Use shards.", reply]);
            let (_, _, texts, _) = run(&mut state, 400.);
            for expected in [verdict, explanation, "Answer A", "Answer B"] {
                assert!(texts.iter().any(|shown| shown == expected), "{expected} in {texts:?}");
            }
        }

        let round = state.arena.session_mut(Some("ws")).round.as_mut().unwrap();
        round.roles[0].stage = Stage::Failed("Agent disconnected.".into());
        round.roles[2].stage = Stage::Failed("The judge needs both answers.".into());
        let (_, _, texts, _) = run(&mut state, 400.);
        for expected in ["No verdict", "Failed", "Agent disconnected.", "Use shards."] {
            assert!(texts.iter().any(|shown| shown == expected), "{expected} in {texts:?}");
        }
    }

    #[test]
    fn setup_exposes_benchmarks_thinking_presets_and_palette_role_colors() {
        use crate::protocol::{AgentModelDefinition, ThinkingOption};
        let (ctx, mut state) = arena_with_a_question();
        ctx.enable_accesskit();
        state.config.arena_visualizations = false;
        state.providers = vec![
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
        ];
        state.arena.session_mut(Some("ws")).choices[0].model = Some("claude-opus-5-6".into());

        // Role colors come from Palette, never hardcoded RGB literals.
        let p = state.palette;
        assert_eq!(role_color(&p, 0), p.status_text(p.dot_running, p.surface1));
        assert_eq!(role_color(&p, 1), p.status_text(p.dot_danger, p.surface1));
        assert_eq!(role_color(&p, 2), p.foreground_muted);

        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 1100.))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show(ui, state));
            let tree = out.platform_output.accesskit_update.take().unwrap();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            (tree, texts)
        };

        frame(&mut state, vec![]);
        let (tree, _) = frame(&mut state, vec![]);
        for expected in [
            "Agent A provider: Claude",
            "Agent A model: Opus 5.6",
            "Agent A thinking: Default",
            "Arena model presets",
        ] {
            assert!(
                tree.nodes.iter().any(|(_, node)| node.label() == Some(expected)),
                "missing accessible node {expected}"
            );
        }
        assert!(
            tree.nodes.iter().any(|(_, node)| {
                node.role() == egui::accesskit::Role::Label
                    && node.value().is_some_and(|value| value.starts_with("Benchmark "))
            }),
            "expected benchmark score badge in Arena setup"
        );

        // Open Arena presets and apply "Same provider".
        let (_, node) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Arena model presets"))
            .unwrap();
        let rect = node.bounds().unwrap();
        let pos = pos2((rect.x0 + rect.x1) as f32 * 0.5, (rect.y0 + rect.y1) as f32 * 0.5);
        frame(&mut state, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        for _ in 0..3 {
            frame(&mut state, vec![]);
        }
        let (_, texts) = frame(&mut state, vec![]);
        let same = texts
            .iter()
            .rev()
            .find(|(text, _)| text == "Same provider")
            .unwrap_or_else(|| panic!("Same provider preset not in {texts:?}"))
            .1
            .center();
        frame(&mut state, vec![egui::Event::PointerMoved(same)]);
        for pressed in [true, false] {
            frame(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: same,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert_eq!(
            state.arena.session(Some("ws")).choices.clone().map(|c| c.provider),
            ["claude", "claude", "claude"]
        );
    }

    #[test]
    fn logo_cache_reuses_texture_for_same_icon_and_size() {
        let ctx = egui::Context::default();
        let mut kept = None;
        let first = logo(&ctx, &mut kept, Icon::Bot, 24).expect("first badge");
        let second = logo(&ctx, &mut kept, Icon::Bot, 24).expect("cached badge");
        assert_eq!(first.id(), second.id(), "same icon and size must hit cache");

        let resized = logo(&ctx, &mut kept, Icon::Bot, 32).expect("resized badge");
        assert_ne!(first.id(), resized.id(), "size change must regenerate badge");
    }

    #[test]
    fn stop_round_requires_confirmation_before_stopping() {
        let (ctx, mut state) = arena_with_a_question();
        state.config.arena_visualizations = false;
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 900.))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| show(ui, state));
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            texts
        };
        let click_label = |frame: &mut dyn FnMut(&mut AppState, Vec<egui::Event>) -> Vec<(String, Rect)>,
                           state: &mut AppState,
                           label: &str| {
            let texts = frame(state, vec![]);
            let pos = texts
                .iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("missing {label} in {texts:?}"))
                .1
                .center();
            frame(state, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    state,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };

        frame(&mut state, vec![]);
        arena::start(&mut state);
        assert!(state.arena.session(Some("ws")).round.as_ref().unwrap().active());

        // First click opens inline Keep / Stop round confirmation without stopping yet.
        click_label(&mut frame, &mut state, "Stop round");
        assert!(
            state.arena.session(Some("ws")).round.as_ref().unwrap().active(),
            "first click must not stop an active round"
        );
        let texts = frame(&mut state, vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Keep"), "expected Keep confirmation button");

        // Clicking Keep dismisses confirmation and leaves the round running.
        click_label(&mut frame, &mut state, "Keep");
        assert!(state.arena.session(Some("ws")).round.as_ref().unwrap().active());

        // Clicking Stop round then confirming stops the round.
        click_label(&mut frame, &mut state, "Stop round");
        click_label(&mut frame, &mut state, "Stop round");
        assert!(!state.arena.session(Some("ws")).round.as_ref().unwrap().active());
        assert!(state.arena.session(Some("ws")).round.as_ref().unwrap().stopped);
    }

    #[test]
    fn closing_active_arena_tab_confirms_while_idle_closes_immediately() {
        let (ctx, mut state) = arena_with_a_question();
        ctx.enable_accesskit();
        state.active_view = ActiveView::Arena;
        let p = state.palette;
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 900.))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let tabs = rail(ui, state, 600.);
                show_rail(ui, state, &p, 0., &tabs, 20.);
            });
            let tree = out.platform_output.accesskit_update.take().unwrap();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            (tree, texts)
        };
        let click_at = |frame: &mut dyn FnMut(&mut AppState, Vec<egui::Event>) -> (egui::accesskit::TreeUpdate, Vec<(String, Rect)>),
                        state: &mut AppState,
                        pos: egui::Pos2| {
            frame(state, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    state,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };

        // Start an active round so closing the tab must prompt.
        arena::start(&mut state);
        assert!(state.arena.is_pinned_to("ws"));
        let (tree, _) = frame(&mut state, vec![]);
        let close_pos = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Close Agent Arena")).then(|| {
                    let b = node.bounds().unwrap();
                    pos2((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
                })
            })
            .expect("Close Agent Arena button");
        click_at(&mut frame, &mut state, close_pos);
        assert!(state.arena.is_pinned_to("ws"), "active round must not close without confirmation");
        let (_, texts) = frame(&mut state, vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Close Agent Arena?"));
        let confirm_pos = texts
            .iter()
            .find(|(t, _)| t == "Stop and close")
            .expect("Stop and close button")
            .1
            .center();
        click_at(&mut frame, &mut state, confirm_pos);
        assert!(!state.arena.is_pinned_to("ws"));
        assert_eq!(state.active_view, ActiveView::Conversation);

        // Idle arena tab closes immediately with no dialog.
        state.arena.open_in_workspace(Some("ws"));
        state.active_view = ActiveView::Arena;
        let (tree, _) = frame(&mut state, vec![]);
        let close_pos = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Close Agent Arena")).then(|| {
                    let b = node.bounds().unwrap();
                    pos2((b.x0 + b.x1) as f32 * 0.5, (b.y0 + b.y1) as f32 * 0.5)
                })
            })
            .expect("Close Agent Arena button");
        click_at(&mut frame, &mut state, close_pos);
        assert!(!state.arena.is_pinned_to("ws"));
        assert_eq!(state.active_view, ActiveView::Conversation);
    }

    #[test]
    fn preview_cap_bounds_giant_paragraphs_at_utf8_boundaries() {
        let short = "Short reply.";
        assert_eq!(preview_cap(short, 64), short);

        let multi = "é".repeat(40);
        let capped = preview_cap(&multi, 15);
        assert!(capped.len() <= 15 && capped.len() % 'é'.len_utf8() == 0);
        assert!(capped.chars().all(|c| c == 'é'));
    }

    #[test]
    fn connected_without_providers_explains_empty_state_in_setup() {
        let (ctx, mut state) = arena_with_a_question();
        state.providers.clear();
        state.arena.session_mut(Some("ws")).prompt.clear();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(980., 900.))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show(ui, &mut state));
        out.textures_delta.clear();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("No available providers")),
            "expected no-provider empty state in {texts:?}"
        );
    }

    #[test]
    fn narrow_stacked_round_open_chat_buttons_open_each_distinct_agent() {
        let (ctx, mut state) = arena_with_a_question();
        state.config.animate_interface = false;
        let mut clock = 0.0;
        watch(&ctx, &mut state, &mut clock, 0.1);
        arena::start(&mut state);
        answer(&mut state, ["Use one writer.", "Use shards.", "Winner: B\n\nIt scales."]);
        for i in 0..3 {
            let id = format!("agent {i}");
            let snap = crate::protocol::AgentSnapshot {
                id: id.clone(),
                provider: "claude".into(),
                cwd: "/repo".into(),
                status: "idle".into(),
                title: Some(format!("Chat {i}")),
                ..Default::default()
            };
            state
                .agents
                .insert(id, crate::state::AgentEntry::from_snapshot(snap, None));
        }
        let mut run = |state: &mut AppState, events: Vec<egui::Event>| {
            clock += 0.2;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(340., 1600.))),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| show(ui, state));
            let buttons: Vec<Pos2> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Open chat" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            buttons
        };
        let buttons = run(&mut state, vec![]);
        assert_eq!(buttons.len(), 3, "expected 3 Open chat buttons in narrow stacked round");
        for (pos, expected_id) in buttons.into_iter().zip(["agent 2", "agent 0", "agent 1"]) {
            run(&mut state, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    &mut state,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(state.selected_agent_id.as_deref(), Some(expected_id));
        }
    }

    #[test]
    fn mid_width_stacked_round_open_chat_buttons_have_distinct_ids() {
        // Width 440 keeps cards stacked (< 610) while role rows use the single-row layout (>= 360).
        // Judge displays the winning fighter's disc letter (1), so role_row must salt by role_index.
        let (ctx, mut state) = arena_with_a_question();
        state.config.animate_interface = false;
        let mut clock = 0.0;
        watch(&ctx, &mut state, &mut clock, 0.1);
        arena::start(&mut state);
        answer(&mut state, ["Use one writer.", "Use shards.", "Winner: B\n\nIt scales."]);
        for i in 0..3 {
            let id = format!("agent {i}");
            let snap = crate::protocol::AgentSnapshot {
                id: id.clone(),
                provider: "claude".into(),
                cwd: "/repo".into(),
                status: "idle".into(),
                title: Some(format!("Chat {i}")),
                ..Default::default()
            };
            state
                .agents
                .insert(id, crate::state::AgentEntry::from_snapshot(snap, None));
        }
        let mut run = |state: &mut AppState, events: Vec<egui::Event>| {
            clock += 0.2;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440., 1600.))),
                time: Some(clock),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| show(ui, state));
            let buttons: Vec<Pos2> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Open chat" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            buttons
        };
        let buttons = run(&mut state, vec![]);
        assert_eq!(buttons.len(), 3, "expected 3 Open chat buttons at 440px");
        for (pos, expected_id) in buttons.into_iter().zip(["agent 2", "agent 0", "agent 1"]) {
            run(&mut state, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                run(
                    &mut state,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(state.selected_agent_id.as_deref(), Some(expected_id));
        }
    }

    #[test]
    fn narrow_round_actions_never_overlap_page_title() {
        let (ctx, mut state) = arena_with_a_question();
        state.config.animate_interface = false;
        arena::start(&mut state);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(340., 900.))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| show(ui, &mut state));
        out.textures_delta.clear();
        let rect_of = |label: &str| {
            out.shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(Rect::from_min_size(text.pos, text.galley.size()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let title = rect_of("Agent Arena");
        let stop = rect_of("Stop round");
        assert!(
            !title.intersects(stop),
            "Stop round {stop:?} must not overlap Agent Arena title {title:?} on narrow viewports"
        );
    }
}
