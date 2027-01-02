use crate::motion::{self, PageAt};
use crate::pane::{self, Pane};
use crate::sidebar_tree::SidebarRowKind;
use crate::state::{ActiveView, AppState};
use crate::theme::Palette;
use crate::ui::settings_view::show_settings;
use crate::ui::sidebar::BAR_HEIGHT;
use crate::ui::tab_rail::{chrome_rail_key, show_tab_rail};
use crate::ui::timeline::TimelineOpts;
use crate::ui::{
    CARD_RADIUS, across, agent_graph, arena, timeline_tasks, browser, bug_reports, composer, cua,
    find, new_workspace, overview, plugins, processes, quick_terminal, schedules, session_import,
    skills, split, spydr, statistics, sweep, tab_drag, terminal, timeline, visual_ask, widgets,
    workspace_map,
};
use crate::win2k::{self, Edge};
use crate::{flow, winxp};
use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};

/// Draws the tabs and the page of a property sheet with the current view on it. Returns where a
/// toast sits.
pub(super) fn show_sheet(ui: &mut Ui, state: &mut AppState, p: &Palette, tabs_on_left: bool, shell_right: f32) -> Pos2 {
    /// Space between the edge of the sheet and what is on it.
    const PAD: f32 = 6.0;
    let mut sheet = ui.available_rect_before_wrap();
    sheet.min.y += BAR_HEIGHT;
    sheet.max.x -= 2.0;
    if !state.show_left_sidebar || state.focus_mode {
        sheet.min.x += 2.0;
    }
    sheet.max = sheet.max.max(sheet.min);
    paint_sheet(ui.painter(), p, sheet, winxp::WINDOW);
    let spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let bar_id = ui.scope_id();
    let sidebar_hidden = !state.show_left_sidebar || state.focus_mode || state.zen_panels.in_zen();
    let retain_rail = !p.win2k
        && !state.zen_panels.flying()
        && !(state.yolo_mode && sidebar_hidden)
        && !(state.vibe.shows_dock_orb() && sidebar_hidden)
        && !egui::Popup::is_id_open(ui.ctx(), bar_id.with("new_tab_menu"));
    if retain_rail {
        let bar = Rect::from_min_size(
            ui.cursor().min,
            Vec2::new(ui.available_width(), BAR_HEIGHT),
        );
        let key = chrome_rail_key(state, tabs_on_left, bar.width(), state.zen_panels.visibility(), shell_right);
        pane::show_with_key(ui, Pane::Chrome, key, bar, |ui| {
            show_tab_rail(ui, state, p, tabs_on_left, shell_right, bar_id);
            0.0
        });
    } else {
        show_tab_rail(ui, state, p, tabs_on_left, shell_right, bar_id);
    }
    ui.spacing_mut().item_spacing = spacing;

    let mut page = sheet.shrink(PAD);
    page.max = page.max.max(page.min);
    // A page of controls is grey. The conversation is white in a well of its own.
    let on_page = if state.active_view == ActiveView::Conversation { *p } else { p.on_face() };
    let stack = widgets::painted_fill(on_page.surface0);
    let mut content = ui.new_child(egui::UiBuilder::new().max_rect(page).ui_stack_info(stack));
    content.set_clip_rect(page.intersect(ui.clip_rect()));
    state.palette = on_page;
    let toast_anchor = show_active_view(&mut content, state, &on_page, page);
    // The settings can pick another theme meanwhile.
    if state.palette == on_page {
        state.palette = *p;
    }
    quick_terminal::show(ui.ctx(), state, page, page);
    toast_anchor
}

/// Paints the sheet that the tabs of a classic theme stand on. The active tab covers its
/// edge, so it comes first. In Windows XP it fades from `top` to the color of the window.
pub(super) fn paint_sheet(painter: &egui::Painter, p: &Palette, sheet: Rect, top: Color32) {
    if !sheet.is_positive() {
        return;
    }
    if p.win2k {
        win2k::paint_bevel(painter, sheet, win2k::FACE, Edge::Raised);
    } else if p.macos9 {
        crate::macos9::frame(painter, sheet, p.surface1, false);
    } else if p.nextstep {
        crate::nextstep::frame(painter, sheet, p.surface1, Edge::Raised);
    } else if p.winxp {
        let soft = if top == winxp::WINDOW { winxp::SURFACE_SOFT } else { top };
        let stops = [(0.0, top), (0.04, soft), (1.0, winxp::FACE)];
        painter.add(egui::Shape::mesh(winxp::vgrad_rounded_mesh(sheet, 0.0, 2.0, &stops)));
        painter.rect_stroke(
            sheet,
            CornerRadius { nw: 0, ne: 2, sw: 2, se: 2 },
            Stroke::new(1.0, winxp::BORDER),
            StrokeKind::Inside,
        );
    }
}

type CardFillCacheKey = ([u32; 4], Color32, u32, bool, u32);
type CardEdgeCacheKey = ([u32; 4], Color32, Color32, u32, bool, u32);

fn card_fill_mesh(ctx: &egui::Context, card: Rect, fill: Color32) -> (CardFillCacheKey, std::sync::Arc<egui::Mesh>) {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(CardFillCacheKey, std::sync::Arc<egui::Mesh>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let (feathering, feathering_size) = ctx.tessellation_options(|o| (o.feathering, o.feathering_size_in_pixels.to_bits()));
    let key: CardFillCacheKey = (
        [
            card.min.x.to_bits(),
            card.min.y.to_bits(),
            card.max.x.to_bits(),
            card.max.y.to_bits(),
        ],
        fill,
        ctx.pixels_per_point().to_bits(),
        feathering,
        feathering_size,
    );
    let mesh = CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if let Some((k, m)) = guard.as_ref()
            && *k == key
        {
            return std::sync::Arc::clone(m);
        }
        let arc = std::sync::Arc::new(widgets::tessellated(
            ctx,
            egui::Shape::rect_filled(card, CARD_RADIUS, fill),
        ));
        *guard = Some((key, std::sync::Arc::clone(&arc)));
        arc
    });
    (key, mesh)
}

/// Paints the rounded card fill using a GPU-retained cached mesh when wgpu retention is active,
/// falling back to `Shape::rect_filled` on CPU/OpenGL and headless tests.
pub(super) fn paint_card_fill(painter: &egui::Painter, card: Rect, fill: Color32) {
    if !pane::is_gpu_used() {
        painter.rect_filled(card, CARD_RADIUS, fill);
        return;
    }
    let (key, mesh) = card_fill_mesh(painter.ctx(), card, fill);
    use std::hash::{Hash, Hasher};
    let mut hasher = widgets::FxHasher::default();
    0x4649_4c4cu32.hash(&mut hasher);
    key.hash(&mut hasher);
    pane::paint_cached_mesh(painter, hasher.finish(), painter.clip_rect(), mesh);
}

fn card_corners_mesh(card: Rect, outside: Color32) -> egui::Mesh {
    const STEPS: u32 = 8;
    let mut mesh = egui::Mesh::default();
    let radius = CARD_RADIUS
        .min(card.width() * 0.5)
        .min(card.height() * 0.5);
    if radius <= 0.0 {
        return mesh;
    }
    for (i, corner) in [card.right_bottom(), card.left_bottom(), card.left_top(), card.right_top()]
        .into_iter()
        .enumerate()
    {
        let center = corner
            + Vec2::new(
                (card.center().x - corner.x).signum(),
                (card.center().y - corner.y).signum(),
            ) * radius;
        let first = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, outside);
        for step in 0..=STEPS {
            let quarter = i as f32 + step as f32 / STEPS as f32;
            let on_arc = Vec2::angled(quarter * std::f32::consts::FRAC_PI_2) * radius;
            mesh.colored_vertex(center + on_arc, outside);
        }
        for step in 1..=STEPS {
            mesh.add_triangle(first, first + step, first + step + 1);
        }
    }
    mesh
}

fn card_edge_mesh(
    ctx: &egui::Context,
    card: Rect,
    outside: Color32,
    border: Color32,
) -> (CardEdgeCacheKey, std::sync::Arc<egui::Mesh>) {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(CardEdgeCacheKey, std::sync::Arc<egui::Mesh>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let (feathering, feathering_size) = ctx.tessellation_options(|o| (o.feathering, o.feathering_size_in_pixels.to_bits()));
    let key: CardEdgeCacheKey = (
        [
            card.min.x.to_bits(),
            card.min.y.to_bits(),
            card.max.x.to_bits(),
            card.max.y.to_bits(),
        ],
        outside,
        border,
        ctx.pixels_per_point().to_bits(),
        feathering,
        feathering_size,
    );
    let mesh = CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if let Some((k, m)) = guard.as_ref()
            && *k == key
        {
            return std::sync::Arc::clone(m);
        }
        let mut mesh = card_corners_mesh(card, outside);
        let stroke = Stroke::new(1.0, border);
        let stroke_mesh = widgets::tessellated(
            ctx,
            egui::Shape::rect_stroke(card, CARD_RADIUS, stroke, StrokeKind::Inside),
        );
        mesh.append(stroke_mesh);
        let arc = std::sync::Arc::new(mesh);
        *guard = Some((key, std::sync::Arc::clone(&arc)));
        arc
    });
    (key, mesh)
}

/// Rounds the corners of what was drawn in `card` by covering them with `outside`, and outlines it.
pub(super) fn paint_card_edge(painter: &egui::Painter, card: Rect, outside: Color32, border: Color32) {
    if !pane::is_gpu_used() {
        painter.add(egui::Shape::mesh(card_corners_mesh(card, outside)));
        painter.rect_stroke(card, CARD_RADIUS, Stroke::new(1.0, border), StrokeKind::Inside);
        return;
    }
    let (key, mesh) = card_edge_mesh(painter.ctx(), card, outside, border);
    use std::hash::{Hash, Hasher};
    let mut hasher = widgets::FxHasher::default();
    0x4544_4745u32.hash(&mut hasher);
    key.hash(&mut hasher);
    pane::paint_cached_mesh(painter, hasher.finish(), painter.clip_rect(), mesh);
}

/// From where the page now open slides in: from the side of its tab, else from the side of its row in
/// the sidebar, else from below.
fn page_direction(state: &AppState, before: &PageAt) -> Vec2 {
    let below = Vec2::new(0.0, 1.0);
    let conversation = ActiveView::Conversation;
    if before.view != conversation || state.active_view != conversation {
        return below;
    }
    let side = |from: Option<usize>, to: Option<usize>| {
        let (from, to) = (from?, to?);
        (from != to).then_some(if to > from { 1.0 } else { -1.0 })
    };
    let tabs = state.visual_workspace_tabs();
    let tab = |id: Option<&str>| tabs.iter().position(|tab| Some(tab.as_str()) == id);
    if let Some(x) = side(tab(before.agent.as_deref()), tab(state.selected_agent_id.as_deref())) {
        return Vec2::new(x, 0.0);
    }
    let row = |workspace: Option<&str>, agent: Option<&str>| {
        state.sidebar_tree.rows().iter().position(|row| match &row.kind {
            SidebarRowKind::Workspace { workspace_id, .. } => Some(workspace_id.as_str()) == workspace,
            SidebarRowKind::Agent { agent_id, .. } => Some(agent_id.as_str()) == agent,
            SidebarRowKind::ProviderSubagent { parent_agent_id, .. } => {
                Some(parent_agent_id.as_str()) == agent
            }
            SidebarRowKind::GroupHeader { .. } => false,
            SidebarRowKind::Bundle { members, collapsed, .. } => {
                *collapsed && workspace.is_some_and(|id| members.iter().any(|member| member == id))
            }
        })
    };
    let from = row(before.workspace.as_deref(), before.agent.as_deref());
    let to = row(state.selected_workspace_id.as_deref(), state.selected_agent_id.as_deref());
    side(from, to).map_or(below, |y| Vec2::new(0.0, y))
}

/// Computes a retention key for [`Pane::Page`] covering view selection and background revisions.
fn page_key(state: &AppState) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = widgets::FxHasher::default();
    (state.active_view as u8).hash(&mut h);
    state.selected_workspace_id.hash(&mut h);
    state.selected_agent_id.hash(&mut h);
    state.workspaces_version.hash(&mut h);
    state.agents_version.hash(&mut h);
    state.provider_subagents_version.hash(&mut h);
    state.project_icons_version.hash(&mut h);
    state.sweep_version.hash(&mut h);
    state.subscriptions_revision.hash(&mut h);
    state.statistics.revision.hash(&mut h);
    if state.active_view == ActiveView::Statistics {
        state.statistics_page.view_key().hash(&mut h);
    }
    state.processes.revision.hash(&mut h);
    state.bug_reports.revision.hash(&mut h);
    state.visual_ask.revision.hash(&mut h);
    state.session_import.generation.hash(&mut h);
    state.explorer.diff_version.hash(&mut h);
    state.browser.selected_tab_id.hash(&mut h);
    state.browser.tabs.len().hash(&mut h);
    state.browser.active_isolated_profile.hash(&mut h);
    if let Some(iso) = state.browser.active_isolated() {
        iso.selected_tab_id.hash(&mut h);
        iso.tabs.len().hash(&mut h);
        iso.label.hash(&mut h);
        iso.error.hash(&mut h);
        iso.engine_running.hash(&mut h);
    }
    state.terminal_tabs.selected.hash(&mut h);
    state.terminal_tabs.entries.len().hash(&mut h);
    if state.active_view == ActiveView::Cua {
        state.daemon_url.hash(&mut h);
        state.cua_available().hash(&mut h);
        state.cua.tab_screen.hash(&mut h);
        state.cua.tab_settings_open.hash(&mut h);
        state.cua.transport_pref.hash(&mut h);
        state.cua.tailremote_hint_dismissed.hash(&mut h);
        state.cua.tailremote_tab_id.hash(&mut h);
        state.cua.pending_call.hash(&mut h);
        state.cua.error.hash(&mut h);
        state.cua.action_error.hash(&mut h);
        state.cua.notice.hash(&mut h);
        state.cua.control.error.hash(&mut h);
        state.cua.is_shm_active().hash(&mut h);
        state.cua.stream_fallback.hash(&mut h);
        state.cua.preview_resolution(state.cua.tab_screen).hash(&mut h);
        if let Some(status) = state.cua.status.as_ref() {
            status.updated_at.hash(&mut h);
            status.takeover.paused.hash(&mut h);
            (status.resolution.requested as u8).hash(&mut h);
            (status.resolution.effective as u8).hash(&mut h);
            (status.private_desktop.state as u8).hash(&mut h);
            status.local.running.hash(&mut h);
            if let Some(tr) = status.tailremote.as_ref() {
                tr.supported.hash(&mut h);
                tr.installed.hash(&mut h);
                tr.running.hash(&mut h);
                tr.mode.hash(&mut h);
                tr.url.is_some().hash(&mut h);
                tr.error.hash(&mut h);
            }
        }
    }
    std::mem::discriminant(&state.connection).hash(&mut h);
    state.yolo_mode.hash(&mut h);
    state.update_ready.hash(&mut h);
    state.update_toast.revision.hash(&mut h);
    state.config.ui_font_size.to_bits().hash(&mut h);
    state.config.code_font_size.to_bits().hash(&mut h);
    state.config.content_font_size.to_bits().hash(&mut h);
    (state.config.density as u8).hash(&mut h);
    state.config.zen_mode.hash(&mut h);
    state.config.show_fps_hud.hash(&mut h);
    state.config.show_cpu_use.hash(&mut h);
    state.config.vsync.hash(&mut h);
    state.config.adaptive_sync.hash(&mut h);
    if state.active_view == ActiveView::Tasks {
        state.config.timeline_tasks.use_kanban_board().hash(&mut h);
    }
    state.schedules.items.len().hash(&mut h);
    state.schedules.loaded.hash(&mut h);
    state.schedules.loading.hash(&mut h);
    state.schedules.error.is_some().hash(&mut h);
    state.schedules.editor.is_some().hash(&mut h);
    h.finish()
}

/// Draws the current view into `bounds` and returns where a toast sits: the middle of the content,
/// or above the message box and in line with it.
pub(super) fn show_active_view(ui: &mut Ui, state: &mut AppState, p: &Palette, bounds: Rect) -> Pos2 {
    let mut toast_anchor = Pos2::new(bounds.center().x, bounds.bottom() - 24.0);
    state.enforce_active_view_enabled();
    // Split panes stay put when focus switches between them.
    let agent = state.selected_agent_id.as_deref().filter(|_| !state.is_split());
    let slide = motion::page_offset(
        state.active_view,
        state.selected_workspace_id.as_deref(),
        agent,
        |before| page_direction(state, before),
    );
    let slide = (slide != Vec2::ZERO).then(|| egui::emath::TSTransform::from_translation(slide));
    let page_from = motion::mark(ui);
    let keeps_browser_screencast = state.active_view == ActiveView::Browser
        || (state.active_view == ActiveView::Conversation && state.is_split_showing_browser())
        || state.cua_uses_embedded_tailremote();
    if !keeps_browser_screencast {
        state.sync_browser_screencast(false);
    }
    if state.active_view != ActiveView::Settings {
        state.pairing.hide();
    }
    if state.active_view != ActiveView::Arena {
        arena::release(ui.ctx());
    }
    match state.active_view {
        ActiveView::AgentGraph => agent_graph::show_agent_graph(ui, state),
        ActiveView::AotPlugin => plugins::show_aot_plugin_screen(ui, state),
        ActiveView::Arena => arena::show(ui, state),
        ActiveView::Spydr => spydr::show(ui, state),
        ActiveView::NewWorkspace => {
            toast_anchor.y = new_workspace::show_new_workspace(ui, state) - 12.0;
        }
        ActiveView::Conversation => {
            let (from, right) = (motion::mark(ui), ui.available_rect_before_wrap().right());
            timeline_tasks::show_block_details_panel(ui, state);
            let to = motion::mark(ui);
            let details = (to.0 > from.0).then_some(from..to);
            let page = ui.available_rect_before_wrap();
            let column = composer::composer_column(ui, state).with_min_y(0.0).with_max_y(0.0);
            let page_fill = if p.glass.is_some() { Color32::TRANSPARENT } else { p.surface0 };
            let show_composer = !state.is_split() || state.split_has_agent_pane();
            if show_composer {
                let composer_fill = if p.macos9 || p.nextstep {
                    p.surface_sidebar
                } else if p.win2k {
                    win2k::FACE
                } else if p.winxp {
                    winxp::FACE
                } else {
                    page_fill
                };
                let composer_key = {
                    use std::hash::{Hash as _, Hasher as _};
                    let mut h = widgets::FxHasher::default();
                    state.selected_agent_id.hash(&mut h);
                    state.selected_workspace_id.hash(&mut h);
                    (state.active_view as u8).hash(&mut h);
                    state.is_split().hash(&mut h);
                    state.split_layout.as_ref().map(|s| s.active_pane).hash(&mut h);
                    (state.explorer.active_tab as u8).hash(&mut h);
                    state.show_right_explorer.hash(&mut h);
                    if state.active_view == ActiveView::Tasks {
        state.config.timeline_tasks.use_kanban_board().hash(&mut h);
    }
    state.schedules.items.len().hash(&mut h);
                    state.yolo_mode.hash(&mut h);
                    state.dictation.is_active().hash(&mut h);
                    state.agents_version.hash(&mut h);
                    state.workspaces_version.hash(&mut h);
                    state.config.ui_font_size.to_bits().hash(&mut h);
                    state.config.content_font_size.to_bits().hash(&mut h);
                    state.config.code_font_size.to_bits().hash(&mut h);
                    state.config.spellcheck.hash(&mut h);
                    (state.config.content_width as u8).hash(&mut h);
                    (state.config.density as u8).hash(&mut h);
                    std::mem::discriminant(&state.connection).hash(&mut h);
                    state.composer_text.len().hash(&mut h);
                    state.composer_images.len().hash(&mut h);
                    if let Some(id) = state.selected_agent_id.as_deref()
                        && let Some(d) = state.drafts.get(id)
                    {
                        d.text.len().hash(&mut h);
                        d.images.len().hash(&mut h);
                    }
                    h.finish()
                };
                let composer = egui::Panel::bottom("paseo_composer_panel")
                    .frame(egui::Frame::new().fill(composer_fill))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        super::question_queue::show(ui, state, p);
                        super::steer_queue::show(ui, state);
                        pane::show_with_key(ui, Pane::Composer, composer_key, ui.available_rect_before_wrap(), |ui| {
                            composer::show_composer(ui, state);
                            0.0
                        })
                    });
                let rect = composer.response.rect;
                // The panel was laid out with the previous height.
                let id = egui::Id::unique("composer_height");
                let height = rect.height();
                if ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(id, 0.0), height)) != height {
                    ui.ctx().request_discard("the composer changed its height");
                }
                toast_anchor = Pos2::new(column.center().x, rect.top() - 12.0);
            }

            let options = &state.config.timeline_tasks;
            let opts = TimelineOpts {
                content_width: state.config.content_width,
                user_bubble_percent: state.config.user_bubble_percent,
                content_font_size: state.config.content_font_size,
                code_font_size: state.config.code_font_size,
                auto_expand_reasoning: state.config.auto_expand_reasoning,
                display: state.config.chat_display,
                message_gap: state.config.density.message_gap(),
                tool_gap: state.config.density.tool_gap(),
                agent_steps: options.use_agent_steps(),
                tool_icons: options.use_tool_icons(),
                open_failed_calls: options.use_open_failed(),
                block_details_panel: options.use_block_details(),
                rich_turn_footer: options.use_rich_footer(),
                quote_actions: options.use_quote_actions(),
            };
            let mut well = egui::Frame::new().fill(page_fill);
            if p.classic_controls() {
                well = well.stroke(Stroke::new(1.0, p.border)).inner_margin(1.0);
            }
            egui::CentralPanel::default()
                .frame(well)
                .show(ui, |ui| {
                    let from = motion::mark(ui);
                    let view = ui.max_rect();
                    if !state.is_split() {
                        tab_drag::register_drop_zone(ui.ctx(), None, view);
                        if state.find.open
                            && let Some(agent_id) = state.selected_agent_id.clone()
                        {
                            find::prepare(state, &agent_id);
                        }
                    }
                    let find_key = if !state.is_split() && state.find.open {
                        state.find.render_key()
                    } else {
                        0
                    };
                    let conv_key = {
                        use std::hash::{Hash as _, Hasher as _};
                        let mut h = widgets::FxHasher::default();
                        find_key.hash(&mut h);
                        state.find.open.hash(&mut h);
                        state.selected_agent_id.hash(&mut h);
                        state.selected_workspace_id.hash(&mut h);
                        state.is_split().hash(&mut h);
                        state.split_layout.as_ref().map(|s| s.active_pane).hash(&mut h);
                        state.agents_version.hash(&mut h);
                        state.workspaces_version.hash(&mut h);
                        if let Some(id) = state.selected_agent_id.as_deref()
                            && let Some(tl) = state.timelines.get(id)
                        {
                            tl.rows.len().hash(&mut h);
                        }
                        overview::is_open(state).hash(&mut h);
                        (state.config.content_width as u8).hash(&mut h);
                        (state.config.density as u8).hash(&mut h);
                        state.config.ui_font_size.to_bits().hash(&mut h);
                        state.config.content_font_size.to_bits().hash(&mut h);
                        state.config.code_font_size.to_bits().hash(&mut h);
                        state.config.user_bubble_percent.hash(&mut h);
                        state.config.auto_expand_reasoning.hash(&mut h);
                        (state.config.chat_display as u8).hash(&mut h);
                        opts.agent_steps.hash(&mut h);
                        opts.tool_icons.hash(&mut h);
                        opts.open_failed_calls.hash(&mut h);
                        opts.block_details_panel.hash(&mut h);
                        opts.rich_turn_footer.hash(&mut h);
                        opts.quote_actions.hash(&mut h);
                        h.finish()
                    };
                    pane::show_with_key(ui, Pane::Conversation, conv_key, view, |ui| {
                        if state.is_split() {
                            split::show_split_view(ui, state, opts);
                            return 0.0;
                        }
                        let view = ui.max_rect();
                        overview::fit(state, view.width());
                        let overview = overview::is_shown(state, view.width());
                        let wheel = if overview { overview::hold_wheel(ui, view) } else { Vec2::ZERO };
                        timeline::show_timeline(ui, state, opts);
                        let card_from = motion::mark(ui);
                        let drawer_id = egui::Id::unique("overview_drawer");
                        let drawer_moving = state.find.open && flow::is_drawer_moving(drawer_id, overview);
                        if overview {
                            ui.input_mut(|i| i.smooth_scroll_delta += wheel);
                            if drawer_moving {
                                pane::paint_direct(|| overview::show_overview(ui, state, view));
                            } else {
                                overview::show_overview(ui, state, view);
                            }
                        }
                        if drawer_moving {
                            pane::stays_live();
                        }
                        let card = overview.then(|| card_from..motion::mark(ui));
                        flow::drawer(ui, drawer_id, card, Vec2::new(24.0, 0.0), true);
                        0.0
                    });
                    if !state.is_split() && state.find.open {
                        let overview_shown = overview::is_shown(state, view.width());
                        find::show_bar(ui, state, p, view, overview_shown);
                    }
                    if let Some(slide) = slide {
                        motion::shift(ui, from, slide, ui.clip_rect());
                    }
                });
            // The details panel slides in from the right, shifting the page.
            let key = u64::from(details.is_some());
            let shown = motion::settle(egui::Id::unique("conversation_column"), key, column);
            let by = shown.left() - column.left();
            if by != 0.0 {
                motion::shift(ui, to, across(by), ui.clip_rect());
            }
            let travel = Vec2::new(right - page.right(), 0.0);
            flow::drawer(ui, egui::Id::unique("details_drawer"), details, travel, false);
        }
        view => {
            let key = page_key(state);
            let default_y = toast_anchor.y;
            toast_anchor.y = pane::show_with_key(ui, Pane::Page, key, ui.max_rect(), |ui| {
                match view {
                    ActiveView::Browser => browser::show_browser_tab(ui, state),
                    ActiveView::Cua => cua::show_tab(ui, state),
                    ActiveView::Tasks => {
                        if state.config.timeline_tasks.use_kanban_board() {
                            timeline_tasks::show_kanban_tasks_board(ui, state);
                        } else {
                            plugins::show_tasks_list(ui, state);
                        }
                    }
                    ActiveView::Schedules => schedules::show_schedules_screen(ui, state),
                    ActiveView::Terminal => terminal::show(ui, state),
                    ActiveView::Processes => processes::show_processes_screen(ui, state),
                    ActiveView::Skills => skills::show(ui, state),
                    ActiveView::Subscriptions => plugins::show_subscriptions_screen(ui, state),
                    ActiveView::Aliases => plugins::show_aliases_screen(ui, state),
                    ActiveView::Cleanup => plugins::show_cleanup_screen(ui, state),
                    ActiveView::Yolo => plugins::show_yolo_screen(ui, state),
                    ActiveView::Statistics => statistics::show(ui, state),
                    ActiveView::Map => workspace_map::show(ui, state),
                    ActiveView::Sweep => sweep::show(ui, state),
                    ActiveView::ImportSessions => session_import::show(ui, state),
                    ActiveView::BugReports => bug_reports::show(ui, state),
                    ActiveView::VisualAsk => visual_ask::show_playground(ui, state),
                    ActiveView::Settings => show_settings(ui, state, p),
                    ActiveView::AgentGraph
                    | ActiveView::AotPlugin
                    | ActiveView::Arena
                    | ActiveView::Spydr
                    | ActiveView::NewWorkspace
                    | ActiveView::Conversation => {
                        unreachable!()
                    }
                }
                default_y
            });
        }
    }
    // Between conversations the message box stays where it is.
    if state.active_view != ActiveView::Conversation {
        tab_drag::register_drop_zone(ui.ctx(), None, bounds);
        if let Some(slide) = slide {
            motion::shift(ui, page_from, slide, ui.clip_rect());
        }
    }
    toast_anchor
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use std::sync::Arc;

    #[test]
    fn card_fill_and_edge_meshes_hit_cache_and_invalidate_on_input_change() {
        let ctx = egui::Context::default();
        let card = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(400.0, 300.0));
        let p = Palette::for_theme(ThemeKind::PaseoDark);

        let (_, fill_a) = card_fill_mesh(&ctx, card, p.surface0);
        let (_, fill_b) = card_fill_mesh(&ctx, card, p.surface0);
        assert!(Arc::ptr_eq(&fill_a, &fill_b), "identical card fill inputs must hit cache");

        let (_, fill_moved) = card_fill_mesh(&ctx, card.translate(Vec2::new(1.0, 0.0)), p.surface0);
        assert!(!Arc::ptr_eq(&fill_a, &fill_moved), "moved rect must invalidate card fill cache");

        let (_, fill_recolored) = card_fill_mesh(&ctx, card, p.surface1);
        assert!(!Arc::ptr_eq(&fill_a, &fill_recolored), "changed fill color must invalidate cache");

        let (_, edge_a) = card_edge_mesh(&ctx, card, p.surface_sidebar, p.border);
        let (_, edge_b) = card_edge_mesh(&ctx, card, p.surface_sidebar, p.border);
        assert!(Arc::ptr_eq(&edge_a, &edge_b), "identical card edge inputs must hit cache");

        let (_, edge_border) = card_edge_mesh(&ctx, card, p.surface_sidebar, p.border_accent);
        assert!(!Arc::ptr_eq(&edge_a, &edge_border), "changed border color must invalidate cache");

        let (_, edge_outside) = card_edge_mesh(&ctx, card, p.surface0, p.border);
        assert!(!Arc::ptr_eq(&edge_a, &edge_outside), "changed outside color must invalidate cache");

        // Changing tessellation feathering must also invalidate both caches.
        let (_, fill_before) = card_fill_mesh(&ctx, card, p.surface0);
        let (_, edge_before) = card_edge_mesh(&ctx, card, p.surface_sidebar, p.border);
        ctx.tessellation_options_mut(|o| o.feathering = !o.feathering);
        let (_, fill_after) = card_fill_mesh(&ctx, card, p.surface0);
        let (_, edge_after) = card_edge_mesh(&ctx, card, p.surface_sidebar, p.border);
        assert!(!Arc::ptr_eq(&fill_before, &fill_after), "feathering change must invalidate fill cache");
        assert!(!Arc::ptr_eq(&edge_before, &edge_after), "feathering change must invalidate edge cache");
    }

    #[test]
    fn show_sheet_handles_tiny_viewport_without_inverted_rect() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        for kind in [ThemeKind::Windows2000, ThemeKind::WinXp, ThemeKind::MacOs9, ThemeKind::NextStep] {
            let p = Palette::for_theme(kind);
            state.palette = p;
            let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(8.0, 12.0));
            let input = egui::RawInput { screen_rect: Some(tiny), ..Default::default() };
            let output = ctx.run_ui(input, |ui| {
                let _ = show_sheet(ui, &mut state, &p, false, 0.0);
            });
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn card_corners_mesh_clamps_radius_on_tiny_and_empty_rects() {
        let empty = card_corners_mesh(Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::ZERO), Color32::BLACK);
        assert!(empty.vertices.is_empty(), "zero-size rect should produce no corner triangles");

        let tiny = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(6.0, 4.0));
        let mesh = card_corners_mesh(tiny, Color32::BLACK);
        assert!(!mesh.vertices.is_empty());
        for v in &mesh.vertices {
            assert!(
                tiny.expand(0.01).contains(v.pos),
                "corner vertex {:?} must stay inside tiny rect {:?}",
                v.pos,
                tiny
            );
        }
    }

    #[test]
    fn page_key_invalidates_when_tasks_kanban_toggle_changes() {
        let (_ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.active_view = ActiveView::Tasks;
        state.config.timeline_tasks.enabled = true;
        state.config.timeline_tasks.kanban_board = false;
        let list_key = page_key(&state);
        state.config.timeline_tasks.kanban_board = true;
        let kanban_key = page_key(&state);
        assert_ne!(list_key, kanban_key, "toggling tasks kanban view must invalidate Pane::Page key");
    }
}
