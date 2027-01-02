//! Alternate views of the same bodies and links as the galaxy.
use super::*;
use crate::pane::{self, Pane};
use crate::theme::ui_mono;
use crate::ui::widgets::{self, ScrollKey};
use egui::{StrokeKind, pos2, vec2};
use std::hash::{Hash, Hasher};

pub(super) mod guild;
mod art;
mod hive;
pub(super) mod platinum;
mod sortie;
pub(super) mod unix3d;

const MODES: [(GraphMode, Icon, &str, &str); 6] = [
    (GraphMode::Classic, Icon::Globe, "Classic", "Galaxy and replay"),
    (GraphMode::Guild, Icon::Swords, "Guild Hall", "Campaign map and replay"),
    (GraphMode::Platinum, Icon::Monitor, "Platinum", "Desktop and replay"),
    (GraphMode::Unix3d, Icon::LayoutGrid, "Unix 3D", "3D landscape and replay"),
    (GraphMode::Sortie, Icon::Server, "Sortie", "Cluster traffic and replay"),
    (GraphMode::Spydr, Icon::Hive, "Hive", "Colony and replay"),
];

#[derive(Default)]
pub(super) struct Roster {
    guild: guild::Hall,
    of: Option<(Option<usize>, bool, u64, u64)>,
    pub(super) version: u64,
    order: Vec<usize>,
    nodes: Vec<Node>,
    hive: hive::Hive,
    sortie: sortie::Deck,
}

#[derive(Default)]
struct Node {
    parent: Option<usize>,
    first_child: Option<usize>,
    sibling: Option<usize>,
    position: Option<usize>,
    messages: usize,
    children: usize,
    location: String,
    lineage: String,
    assignment: String,
    activity: String,
    context: String,
    description: String,
    headline: String,
    summary: String,
}

impl View {
    pub(crate) fn invalidate_roster(&mut self) {
        self.roster.of = None;
    }
}

impl Roster {
    fn sync(&mut self, state: &AppState, graph: &AgentGraph) {
        let g = &graph.galaxy;
        let of = (g.only(), graph.view.archived, state.workspaces_version, state.agents.revision());
        if self.of == Some(of) {
            return;
        }
        self.of = Some(of);
        self.version += 1;
        self.order.clear();
        self.nodes.clear();
        self.nodes.resize_with(g.bodies.len(), Node::default);
        for link in g.links.iter().rev() {
            let to = link.to;
            if link.kind == LinkKind::Started
                && let Some(from) = link.from
            {
                self.nodes[to].parent = Some(from);
                self.nodes[to].sibling = self.nodes[from].first_child.replace(to);
                self.nodes[from].children += 1;
            } else {
                self.nodes[to].messages += link.times.len();
                if let Some(from) = link.from {
                    self.nodes[from].messages += link.times.len();
                }
            }
        }
        let visible = |i: usize| g.is_inside(None, i) && (of.1 || !g.bodies[i].archived);
        // Walk each family together. A second pass picks up cycles without recursion.
        for roots in [true, false] {
            for start in 0..g.bodies.len() {
                if !visible(start) || roots && self.nodes[start].parent.is_some_and(visible) {
                    continue;
                }
                let mut next = Some(start);
                while let Some(i) = next {
                    if self.nodes[i].position.is_some() {
                        break;
                    }
                    self.nodes[i].position = Some(self.order.len());
                    self.order.push(i);
                    let mut above = i;
                    next = self.nodes[i].first_child;
                    loop {
                        while let Some(j) = next.filter(|&j| !visible(j) || self.nodes[j].position.is_some()) {
                            next = self.nodes[j].sibling;
                        }
                        if next.is_some() || above == start {
                            break;
                        }
                        next = self.nodes[above].sibling;
                        let Some(parent) = self.nodes[above].parent else { break };
                        above = parent;
                    }
                }
            }
        }
    }

    fn describe(&mut self, range: std::ops::Range<usize>, scene: &Scene<'_>) {
        let (graph, state, p) = (&scene.graph, scene.state, scene.p);
        let g = &graph.galaxy;
        for &i in &self.order[range] {
            let b = &g.bodies[i];
            let node = &mut self.nodes[i];
            if !node.description.is_empty() {
                continue;
            }
            let owner = b.provider_parent.as_ref().unwrap_or(&b.id);
            let ws = graph
                .entry(&state.agents, owner)
                .and_then(|a| a.snapshot.workspace_id.as_ref())
                .map(|id| state.workspaces.get(id).map_or(id.as_str(), |w| w.title.as_deref().unwrap_or(&w.name)));
            let project = &g.systems[b.system].name;
            node.location = match ws {
                Some(name) if !name.is_empty() && name != project => format!("{project} / {name}"),
                _ => project.clone(),
            };
            node.lineage = match node.parent {
                Some(j) => format!("From {}", g.bodies[j].title),
                None if node.children > 0 => plural(node.children, "subagent"),
                None => "Independent".into(),
            };
            node.assignment = format!("{} · {}", node.location, node.lineage);
            node.context = b.context.map_or_else(|| "n/a".into(), |n| format!("{:.0}%", n * 100.0));
            node.activity = match b.entries {
                Some(n) => {
                    format!("{} entries · {}", format_compact_count(n as usize), plural(node.messages, "message"))
                }
                None => plural(node.messages, "message"),
            };
            let (_, _, status) = body_status(p, b, p.foreground_muted);
            node.headline = format!("{} · {status}", b.title);
            node.summary = format!("{} · {} · Context {}", node.assignment, node.activity, node.context);
            node.description = format!("{} · {}", node.headline, node.summary);
        }
    }
}

impl Scene<'_> {
    pub(super) fn mode_menu(&mut self, ui: &mut Ui) {
        let p = &self.state.palette;
        let button = IconButton::new(Icon::LayoutGrid, "Choose graph view").tooltip_palette(p).show(ui, &self.p);
        egui::Popup::menu(&button).align(egui::RectAlign::BOTTOM_END).gap(4.0).show(|ui| {
            ui.set_width(ui_row(272.0).min(ui.ctx().content_rect().width() - 24.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Agent graph");
            for (mode, icon, label, detail) in MODES {
                let row =
                    MenuRow { icon: Some(icon), label, detail, selected: mode == *self.mode, ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    *self.mode = mode;
                    ui.close();
                }
            }
        });
    }

    pub(super) fn show_roster(&mut self, ui: &mut Ui) -> Option<String> {
        if *self.mode == GraphMode::Sortie {
            return sortie::show(self, ui);
        }
        let mut roster = std::mem::take(&mut self.graph.view.roster);
        if *self.mode == GraphMode::Spydr {
            let open = hive::show(self, ui, &mut roster);
            self.graph.view.roster = roster;
            return open;
        }
        roster.sync(self.state, self.graph);
        let view = &mut self.graph.view;
        view.rect = self.view;
        let mut key = widgets::FxHasher::default();
        (
            "graph",
            *self.mode,
            roster.version,
            &view.selected,
            self.state.config.zen_mode,
            self.state.config.ui_font_size.to_bits(),
            motion::effect(motion::Effect::GraphAndArena),
        )
            .hash(&mut key);
        let mut open = None;
        pane::show_with_key(ui, Pane::Page, key.finish(), self.view, |ui| {
            open = self.page(ui, &mut roster);
            self.view.bottom()
        });
        self.graph.view.roster = roster;
        open
    }

    fn page(&mut self, ui: &mut Ui, roster: &mut Roster) -> Option<String> {
        let p = self.p;
        let mode = *self.mode;
        let count = roster.order.len();
        let area = self.view;
        let h = ui_row(52.0);
        let field = area.shrink2(vec2(0.0, h));
        let layout = Layout::new(field, mode);
        let per = layout.rows * layout.columns;
        let selected = self.graph.view.selected.as_deref().and_then(|id| self.graph.galaxy.find(id));
        let at = selected.and_then(|i| roster.nodes[i].position).unwrap_or(0);
        let first = at / per * per;
        let end = (first + per).min(count);
        let mut jump = None;
        let mut open = false;
        let paint = ui.painter().clone();
        paint.rect_filled(area, 0, p.surface1);
        let bar = area.shrink2(vec2(10.0, 0.0)).with_max_y(field.top());
        let name = MODES.iter().find(|item| item.0 == mode).unwrap().2;
        let title = if let Some(s) = self.graph.galaxy.only() {
            format!("{name} · {}", self.graph.galaxy.systems[s].name)
        } else {
            name.to_owned()
        };
        let controls = egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center));
        ui.scope_builder(controls, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            self.mode_menu(ui);
            let archive = &mut self.graph.view.archived;
            let tip = if *archive { "Hide archived agents" } else { "Show archived agents" };
            if IconButton::new(Icon::Archive, tip)
                .active(*archive)
                .tooltip_palette(&self.state.palette)
                .show(ui, &p)
                .clicked()
            {
                *archive = !*archive;
                if !*archive && selected.is_some_and(|i| self.graph.galaxy.bodies[i].archived) {
                    self.graph.view.step_back();
                }
                ui.ctx().request_repaint();
            }
            self.show_project_filter(ui, motion::now());
            if count > per {
                let tips = &self.state.palette;
                if IconButton::new(Icon::ChevronRight, "Next page")
                    .shortcut("PageDown")
                    .tooltip_palette(tips)
                    .show(ui, &p)
                    .clicked()
                {
                    jump = Some(end % count);
                }
                if IconButton::new(Icon::ChevronLeft, "Previous page")
                    .shortcut("PageUp")
                    .tooltip_palette(tips)
                    .show(ui, &p)
                    .clicked()
                {
                    jump = Some(if first == 0 { (count - 1) / per * per } else { first - per });
                }
            }
            let mut space = ui.available_rect_before_wrap().shrink2(vec2(8.0, 0.0));
            if space.width() > ui_row(270.0) {
                let page =
                    if count > per { format!("{} to {end} of {count}", first + 1) } else { plural(count, "agent") };
                let r = paint_cached_text(
                    &paint,
                    space.right_center(),
                    Align2::RIGHT_CENTER,
                    page,
                    ui_mono(12.0),
                    p.foreground_muted,
                );
                space.set_right(r.left() - 12.0);
            }
            text(&paint, space, &title, 16.0, p.foreground);
        });
        let min_height = if mode == GraphMode::Platinum { 192.0 } else { 98.0 };
        if count == 0 || field.height() < ui_row(min_height) {
            let msg = if count == 0 { "No agents in view" } else { "Increase window height" };
            center(&paint, field, msg, 13.0, p.foreground_muted);
            return None;
        }
        roster.describe(first..end, self);
        let g = &self.graph.galaxy;
        let current = roster.order[at];
        let columns = layout.columns;
        let mut board = Board { ui, g, roster, p, mode, layout, first, end, current, jump, open, preview: None };
        board.draw();
        jump = board.jump;
        open = board.open;
        let foot = area.shrink2(vec2(14.0, 0.0)).with_min_y(field.bottom());
        let controls = egui::UiBuilder::new().max_rect(foot).layout(egui::Layout::right_to_left(egui::Align::Center));
        let b = &g.bodies[current];
        let n = &roster.nodes[current];
        let preview = &roster.nodes[board.preview.unwrap_or(current)];
        ui.scope_builder(controls, |ui| {
            let tips = &self.state.palette;
            let open_btn = TextButton::new(ButtonKind::Primary, "Open agent").enabled(!b.archived).show(ui, &p);
            if open_btn.clicked() {
                open = true;
            }
            if b.archived {
                open_btn.on_disabled_hover_ui(|ui| widgets::tooltip_text(ui, tips, "Archived agents cannot be opened", None));
            }
            if let Some(parent) = n.parent.and_then(|j| roster.nodes[j].position)
                && IconButton::new(Icon::ChevronUp, "Go to parent").tooltip_palette(tips).show(ui, &p).clicked()
            {
                jump = Some(parent);
            }
            let r = ui.available_rect_before_wrap();
            text(&paint, half(r, false), &preview.headline, 13.0, p.foreground);
            detail(&paint, half(r, true), &preview.summary, p.foreground_muted);
        });
        if !egui::Popup::is_any_open(ui.ctx()) {
            let free = ui.memory(|m| m.focused().is_none());
            let delta = if let Some(key) = ScrollKey::pending(ui.ctx()) {
                ScrollKey::clear(ui.ctx());
                match key {
                    ScrollKey::Page(by) => per as isize * by as isize,
                    ScrollKey::Line(by) => columns as isize * by as isize,
                    ScrollKey::End(by) => count as isize * by as isize,
                }
            } else if free {
                let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
                if pressed(Key::ArrowRight) {
                    1
                } else if pressed(Key::ArrowLeft) {
                    -1
                } else {
                    open |= pressed(Key::Enter);
                    0
                }
            } else {
                0
            };
            if delta != 0 {
                jump = Some(at.saturating_add_signed(delta).min(count - 1));
            }
        }
        let chosen = jump.map_or(current, |pos| roster.order[pos]);
        if jump.is_some() {
            self.graph.view.selected = Some(g.bodies[chosen].id.clone());
            self.graph.view.follows = false;
            ui.ctx().request_repaint();
        }
        (open && !g.bodies[chosen].archived).then(|| g.bodies[chosen].id.clone())
    }
}

fn text(p: &Painter, r: Rect, s: &str, size: f32, color: Color32) {
    paint_truncated_text(p, r.left(), r.center().y, r.width(), s, ui_font(Weight::SemiBold, size), color);
}

fn detail(p: &Painter, r: Rect, s: &str, color: Color32) {
    paint_truncated_text(p, r.left(), r.center().y, r.width(), s, ui_font(Weight::Regular, 12.0), color);
}

fn center(p: &Painter, r: Rect, s: &str, size: f32, color: Color32) {
    let label = truncated_galley(p, s, ui_font(Weight::SemiBold, size), color, r.width().max(0.0));
    p.galley((r.center() - label.size() * 0.5).round(), label, color);
}

fn half(r: Rect, lower: bool) -> Rect {
    if lower { r.with_min_y(r.center().y) } else { r.with_max_y(r.center().y) }
}

fn outline(p: &Painter, r: Rect, radius: u8, w: f32, color: Color32) {
    p.rect_stroke(r, radius, Stroke::new(w, color), StrokeKind::Inside);
}

struct Layout {
    field: Rect,
    grid: Rect,
    rows: usize,
    columns: usize,
    gap: f32,
}

impl Layout {
    fn new(field: Rect, mode: GraphMode) -> Self {
        let margin = (field.width() * 0.032).clamp(8.0, 30.0);
        let mut grid = field.shrink2(vec2(margin, (field.height() * 0.04).min(24.0)));
        let mut columns = 1;
        let mut gap = 0.0;
        let height = match mode {
            GraphMode::Guild => {
                if grid.width() >= ui_row(600.0) && grid.height() > ui_row(360.0) {
                    grid.set_left(grid.left() + (grid.width() * 0.40).round());
                }
                86.0
            }
            GraphMode::Platinum => {
                grid.set_top(grid.top() + ui_row(39.0));
                columns = ((grid.width() / ui_row(175.0)) as usize).clamp(1, 9);
                145.0
            }
            GraphMode::Sortie => {
                if grid.width() > 340.0 {
                    grid = grid.shrink2(vec2(20.0, 0.0));
                }
                72.0
            }
            GraphMode::Spydr => {
                if grid.width() > ui_row(550.0) {
                    gap = (grid.width() * 0.34).round();
                    columns = 2;
                }
                104.0
            }
            GraphMode::Classic | GraphMode::Unix3d => unreachable!(),
        };
        let rows = ((grid.height() / ui_row(height)) as usize).clamp(1, 16);
        Self { field, grid, rows, columns, gap }
    }

    fn slot(&self, slot: usize) -> Rect {
        let w = (self.grid.width() - self.gap) / self.columns as f32;
        let h = self.grid.height() / self.rows as f32;
        let x = (slot % self.columns) as f32 * (w + self.gap);
        let y = (slot / self.columns) as f32 * h;
        Rect::from_min_size((self.grid.min + vec2(x, y)).round(), vec2(w.floor(), h.floor()))
    }
}

struct Board<'a> {
    ui: &'a mut Ui,
    g: &'a Galaxy,
    roster: &'a Roster,
    p: Palette,
    mode: GraphMode,
    layout: Layout,
    first: usize,
    end: usize,
    current: usize,
    jump: Option<usize>,
    open: bool,
    preview: Option<usize>,
}

impl Board<'_> {
    fn draw(&mut self) {
        let l = &self.layout;
        let p = self.ui.painter().with_clip_rect(l.field.intersect(self.ui.clip_rect()));
        let mut palette = self.p;
        match self.mode {
            GraphMode::Guild => {
                art::valley(&p, l.field);
                if l.grid.left() - l.field.left() > 100.0 {
                    let banner = l
                        .grid
                        .with_min_x(l.field.left() + l.field.right() - l.grid.right())
                        .with_max_x(l.grid.left() - 22.0);
                    self.portrait(&p, banner);
                }
            }
            GraphMode::Platinum => {
                palette = Palette::for_theme(ThemeKind::MacOs9);
                art::finder(&p, l, palette);
            }
            GraphMode::Sortie => art::rack(&p, l, palette),
            GraphMode::Spydr => {
                art::honeycomb(&p, l, palette);
                self.cables(&p);
            }
            GraphMode::Classic | GraphMode::Unix3d => unreachable!(),
        }
        let hover_pos = self.ui.input(|i| i.pointer.hover_pos());
        for pos in self.first..self.end {
            let i = self.roster.order[pos];
            let b = &self.g.bodies[i];
            let n = &self.roster.nodes[i];
            let cell = l.slot(pos - self.first);
            let r = match self.mode {
                GraphMode::Platinum => cell.shrink(4.0),
                GraphMode::Sortie => cell.shrink2(vec2(0.0, 2.0)),
                GraphMode::Spydr => cell.shrink2(vec2(0.0, 9.0)),
                _ => cell.shrink2(vec2(0.0, 5.0)),
            };
            let active = i == self.current;
            let widget_id = self.ui.scope_id().with(("agent", &b.id));
            let clip = p.clip_rect().intersect(r);
            let is_hot_now = hover_pos.is_some_and(|pt| clip.contains(pt))
                || self.ui.memory(|m| m.has_focus(widget_id));
            if is_hot_now {
                self.preview = Some(i);
            }
            let mut tile_key = widgets::FxHasher::default();
            (
                self.mode,
                pos,
                i,
                active,
                self.roster.version,
                b.archived,
                b.status as u8,
                b.context.map(f32::to_bits),
                motion::is_on(),
            )
                .hash(&mut tile_key);
            let part = pane::Part {
                place: r,
                key: tile_key.finish(),
                ..pane::Part::new(Pane::Page, self.ui.scope_id().with(("graph_tile", self.mode as u8, &b.id)))
            };
            let mut tile_ui = self.ui.new_child(egui::UiBuilder::new().max_rect(r));
            tile_ui.set_clip_rect(clip);
            let mut jump = None;
            let mut open = false;
            let mut preview = false;
            pane::area(&mut tile_ui, part, |ui| {
                let resp = ui.interact(r, widget_id, Sense::click());
                resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, active, &n.description));
                let hot = resp.hovered() || resp.has_focus();
                if resp.clicked() || resp.double_clicked() {
                    jump = Some(pos);
                    open = resp.double_clicked() || !resp.clicked_by(PointerButton::Primary);
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let focus = resp.has_focus();
                if hot {
                    preview = true;
                }
                let pen = ui.painter().with_clip_rect(clip);
                let (icon, tint, caption) = body_status(palette, b, palette.foreground_muted);
                let tile = Tile { ui, p: &pen, r, palette, b, n, active, hot, icon, tint, caption };
                match self.mode {
                    GraphMode::Guild => tile.member(),
                    GraphMode::Platinum => tile.computer(),
                    GraphMode::Sortie => tile.blade(pos),
                    GraphMode::Spydr => tile.port(pos % 2 == 0 || l.columns == 1),
                    GraphMode::Classic | GraphMode::Unix3d => unreachable!(),
                }
                if focus {
                    outline(&pen, r.shrink(2.0), 3, 2.0, palette.foreground);
                }
            });
            if let Some(pos) = jump {
                self.jump = Some(pos);
            }
            self.open |= open;
            if preview {
                self.preview = Some(i);
            }
        }
    }

    fn portrait(&self, p: &Painter, r: Rect) {
        let body = &self.g.bodies[self.current];
        let n = &self.roster.nodes[self.current];
        let dim = ((r.width() * 0.53).min(r.height() * 0.35) / 16.0).floor() * 16.0;
        let pos = pos2(r.center().x, r.center().y - ui_row(56.0));
        let face = Rect::from_center_size(pos.round(), Vec2::splat(dim));
        let info = r.with_min_y(face.bottom() + 24.0).with_max_y(face.bottom() + 24.0 + ui_row(94.0));
        p.rect_filled(info, 3, art::NIGHT.gamma_multiply(0.92));
        art::trim(p, info, art::GILT);
        let line = |y| info.shrink(8.0).translate(vec2(0.0, y));
        center(p, line(-ui_row(23.0)), &body.title, 18.0, self.p.foreground);
        center(p, line(0.0), &n.location, 12.0, art::GILT);
        center(p, line(ui_row(21.0)), &n.activity, 12.0, self.p.foreground_muted);
        p.rect_filled(face.expand(10.0), 0, art::NIGHT);
        art::trim(p, face.expand(9.0), art::GILT);
        crate::jrpg_avatar::paint_avatar(self.ui, &self.p, face, &body.id, None, 0, 0.0);
    }

    fn cables(&self, p: &Painter) {
        let l = &self.layout;
        if l.columns < 2 {
            return;
        }
        let port = |pos: usize| {
            let cell = l.slot(pos - self.first);
            if pos % 2 == 0 { cell.right_center() } else { cell.left_center() }
        };
        for pos in self.first..self.end {
            let i = self.roster.order[pos];
            let Some(parent) = self.roster.nodes[i].parent else { continue };
            let Some(from) = self.roster.nodes[parent].position.filter(|pos| (self.first..self.end).contains(pos))
            else {
                continue;
            };
            let (a, b) = (port(from), port(pos));
            let active = i == self.current || parent == self.current;
            let tint = if active { self.p.accent_bright } else { self.p.foreground_muted };
            let running = !self.g.bodies[i].archived && self.g.bodies[i].status == AgentStatus::Running;
            art::cable(p, a, b, l.gap, tint, running);
        }
    }
}

struct Tile<'a> {
    ui: &'a Ui,
    p: &'a Painter,
    r: Rect,
    palette: Palette,
    b: &'a Body,
    n: &'a Node,
    active: bool,
    hot: bool,
    icon: Icon,
    tint: Color32,
    caption: &'static str,
}

impl Tile<'_> {
    fn signal(&self, x: f32, y: f32) {
        let pos = pos2(x, y);
        if motion::effect(motion::Effect::GraphAndArena) && !self.b.archived && self.b.status == AgentStatus::Running {
            widgets::paint_spinner(self.p, pos, 11.0, self.tint, motion::now());
        }
        paint_icon(self.ui, self.icon, pos, 16.0, self.tint);
    }

    fn member(&self) {
        let (p, r, pal) = (self.p, self.r, self.palette);
        let gold = art::GILT;
        p.rect_filled(
            r,
            3,
            if self.hot { art::NIGHT.lerp_to_gamma(art::GILT, 0.16) } else { art::NIGHT.gamma_multiply(0.94) },
        );
        art::trim(p, r, if self.active { gold } else { gold.gamma_multiply(0.42) });
        let x = r.left() + if self.n.parent.is_some() { 32.0 } else { 14.0 };
        let size = if r.height() > 66.0 { 48.0 } else { 32.0 };
        let face = Rect::from_center_size(pos2(x + size * 0.5, r.center().y).round(), Vec2::splat(size));
        if self.n.parent.is_some() {
            paint_icon(self.ui, Icon::ChevronRight, pos2(x - 15.0, r.center().y), 14.0, gold);
        }
        crate::jrpg_avatar::paint_avatar(self.ui, &pal, face, &self.b.id, None, 0, 2.0);
        outline(p, face.expand(1.0), 2, 1.0, gold);
        let status_w = if r.width() > ui_row(360.0) { ui_row(134.0) } else { 38.0 };
        let label = r.shrink2(vec2(0.0, 10.0)).with_min_x(face.right() + 12.0).with_max_x(r.right() - status_w - 8.0);
        text(p, half(label, false), &self.b.title, 15.0, if self.active { gold } else { pal.foreground });
        detail(p, half(label, true), &self.n.lineage, pal.foreground_muted);
        let at = r.right() - status_w + 12.0;
        self.signal(at, r.center().y);
        if status_w > 38.0 {
            text(p, r.with_min_x(at + 15.0), self.caption, 12.0, pal.foreground);
        }
    }

    fn computer(&self) {
        let (p, r, pal) = (self.p, self.r, self.palette);
        if self.active || self.hot {
            p.rect_filled(r, 1, if self.active { pal.surface_selected } else { pal.surface_hover });
            outline(p, r, 1, 1.0, pal.accent);
        }
        let y = r.center().y;
        let x = r.center().x;
        let face = pos2(x, y - ui_row(24.0)).round();
        if self.n.children > 0 {
            let back = Rect::from_center_size(face + vec2(-7.0, -7.0), vec2(48.0, 52.0));
            crate::macos9::frame(p, back, crate::macos9::TRACK, false);
            outline(p, back, 2, 1.0, pal.foreground);
        }
        art::mac(p, face, self.b, self.tint, pal);
        self.signal(face.x + 39.0, face.y + 17.0);
        let row = |dy| r.shrink(4.0).translate(vec2(0.0, ui_row(dy)));
        center(p, row(17.0), &self.b.title, 13.0, pal.foreground);
        center(p, row(35.0), &self.n.location, 11.5, pal.foreground_muted);
        center(p, row(51.0), &self.n.lineage, 11.0, pal.accent);
    }

    fn blade(&self, pos: usize) {
        let (p, r, pal) = (self.p, self.r, self.palette);
        let y = r.center().y;
        let mut left = r.left() + 14.0;
        let mut right = r.right() - 14.0;
        p.rect_filled(r, 4, if self.hot { pal.surface3 } else { pal.surface2 });
        outline(p, r, 4, 1.0, if self.active { pal.accent_bright } else { pal.border_accent });
        p.rect_filled(r.shrink(5.0).with_max_x(left - 4.0), 2, self.tint);
        if r.width() > ui_row(500.0) {
            let tag = Rect::from_center_size(pos2(left + 27.0, y), vec2(48.0, 32.0));
            p.rect_filled(tag, 3, pal.surface0);
            paint_cached_text(
                p,
                tag.center(),
                Align2::CENTER_CENTER,
                format!("{:02}", pos + 1),
                ui_mono(13.0),
                pal.foreground_muted,
            );
            left += 64.0;
        }
        if r.width() > ui_row(810.0) {
            art::vents(p, pos2(right - 64.0, y), pal);
            right -= 80.0;
        }
        if r.width() > ui_row(420.0) {
            let block = r.with_min_x(right - ui_row(150.0)).with_max_x(right);
            let strip = block.with_min_y(y + 3.0).with_max_y(y + 14.0);
            let legend = block.with_min_y(y - ui_row(21.0)).with_max_y(y);
            detail(p, legend, "Context", pal.foreground_muted);
            paint_cached_text(
                p,
                legend.right_center(),
                Align2::RIGHT_CENTER,
                &self.n.context,
                ui_mono(12.0),
                pal.foreground,
            );
            art::meter(p, strip, self.b.context, pal);
            right = block.left() - 24.0;
        }
        if r.width() > ui_row(730.0) {
            let stats = r.with_min_x(right - ui_row(175.0)).with_max_x(right);
            text(p, half(stats, false), self.caption, 12.0, pal.foreground);
            detail(p, half(stats, true), &self.n.activity, pal.foreground_muted);
            right = stats.left() - 12.0;
        }
        self.signal(right - 12.0, y);
        let label = r.with_min_x(left).with_max_x(right - 36.0).shrink2(vec2(0.0, 8.0));
        text(p, half(label, false), &self.b.title, 14.0, pal.foreground);
        let assignment = if label.width() >= ui_row(320.0) { &self.n.assignment } else { &self.n.lineage };
        detail(p, half(label, true), assignment, pal.foreground_muted);
    }

    fn port(&self, left: bool) {
        let (p, r, pal) = (self.p, self.r, self.palette);
        let accent = if self.active { pal.accent_bright } else { pal.border_accent };
        p.rect_filled(r, 12, if self.hot { pal.surface3 } else { pal.surface1 });
        outline(p, r, 12, 1.5, accent);
        let y = r.center().y;
        let pos = pos2(if left { r.right() - 30.0 } else { r.left() + 30.0 }, y);
        let hex: Vec<Pos2> = (0..6)
            .map(|k| {
                let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::TAU / 6.0;
                pos + vec2(a.cos(), a.sin()) * 20.0
            })
            .collect();
        p.add(egui::Shape::closed_line(hex, Stroke::new(1.5, self.tint)));
        self.signal(pos.x, pos.y);
        let label = if left { r.with_max_x(r.right() - 43.0) } else { r.with_min_x(r.left() + 43.0) };
        let label = label.shrink2(vec2(15.0, 7.0));
        text(p, label.translate(vec2(0.0, -ui_row(18.0))), &self.b.title, 14.0, pal.foreground);
        detail(p, label, &self.n.lineage, pal.foreground_muted);
        detail(p, label.translate(vec2(0.0, ui_row(18.0))), &self.n.location, pal.accent_bright);
    }
}
