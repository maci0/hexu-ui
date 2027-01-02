//! The run as text: one line per task, indented below its parent, with its state, what its agent does
//! right now and how long it has taken.

use super::*;
use super::web::{Clicked, Scene};
use crate::ui::widgets::truncated_galley;
use egui::{FontId, WidgetInfo, pos2, vec2};
use std::collections::HashMap;

/// From one level to the next.
const INDENT: f32 = 20.0;
/// How long a line glows after its task changed, in seconds.
const GLOW: f64 = 1.6;
/// The widest the text gets. Beyond it, the eye loses the line.
const WIDEST: f32 = 1180.0;

#[derive(Default)]
pub(super) struct Outline {
    /// The task to scroll to.
    pub reveal: Option<TaskId>,
    /// The state each task had, and when it changed.
    seen: HashMap<TaskId, (Status, f64)>,
}

/// A task in the outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    id: TaskId,
    depth: usize,
    /// Which levels above it go on below this line. Bit 0 is the level of the line itself.
    goes_on: u128,
}

/// The tasks from top to bottom. What is below a folded one is left out.
fn lines(tasks: &BTreeMap<TaskId, Task>, root: TaskId, folded: &HashSet<TaskId>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut open = vec![Line { id: root, depth: 0, goes_on: 0 }];
    while let Some(line) = open.pop() {
        lines.push(line);
        if folded.contains(&line.id) {
            continue;
        }
        let children = &tasks[&line.id].children;
        open.extend(children.iter().enumerate().rev().map(|(i, &id)| Line {
            id,
            depth: line.depth + 1,
            goes_on: line.goes_on << 1 | u128::from(i + 1 < children.len()),
        }));
    }
    lines
}

/// The tasks from top to bottom, for the keys that go through them.
pub(super) fn order(tasks: &BTreeMap<TaskId, Task>, root: TaskId, folded: &HashSet<TaskId>) -> Vec<TaskId> {
    lines(tasks, root, folded).into_iter().map(|line| line.id).collect()
}

/// Where the parts of a line start, counted from its left side. A narrow page has fewer of them and puts
/// the state below the title.
#[derive(Clone, Copy, Debug)]
struct Columns {
    role: Option<f32>,
    state: Option<f32>,
    now: Option<f32>,
    /// Where the time ends.
    time: f32,
}

impl Columns {
    fn new(width: f32) -> Self {
        let time = width - ui_row(34.0);
        let wide = |share: f32| (width * share).round();
        if width >= ui_row(880.0) {
            Self { role: Some(wide(0.36)), state: Some(wide(0.36) + ui_row(104.0)), now: Some(wide(0.36) + ui_row(262.0)), time }
        } else if width >= ui_row(640.0) {
            Self { role: None, state: Some(wide(0.44)), now: Some(wide(0.44) + ui_row(154.0)), time }
        } else {
            Self { role: None, state: None, now: None, time }
        }
    }

    const fn is_narrow(self) -> bool {
        self.state.is_none()
    }
}

/// What there is to say about a task beyond its state: the first line of its result or failure, what its
/// agent asks, or the tool it is using.
pub(super) fn now(state: &AppState, task: &Task, id: TaskId, card: &Card) -> Option<String> {
    let first_line = |text: &str| {
        let line = text.lines().map(|line| line.trim_start_matches(['#', '*', '-', '>', ' ']).trim()).find(|line| !line.is_empty())?;
        Some(line.chars().take(160).collect::<String>())
    };
    match task.status {
        Status::Closed | Status::AwaitingApproval => return first_line(task.result.as_deref()?),
        Status::Failed => return first_line(&task.error),
        _ => {}
    }
    if card.spiders.is_empty() {
        return None;
    }
    let now = state.frame_now_secs;
    let calls = || state.spydr.calls(id).filter(|call| !call.is_queued());
    let asked = calls().find_map(|call| state.agents.get(call.agent_id())?.snapshot.pending_permissions.as_ref()?.first());
    if let Some(asked) = asked {
        let text = asked.title.as_deref().filter(|title| !title.is_empty()).unwrap_or(&asked.name);
        return first_line(text).or_else(|| Some("Waits for your answer".to_owned()));
    }
    if let Some(wait) = calls().find_map(|call| state.foreground_wait_for(call.agent_id(), now)) {
        return Some(if wait.short_summary.is_empty() { wait.tool_name } else { format!("{} {}", wait.tool_name, wait.short_summary) });
    }
    // The one that said something last.
    let quiet = calls().filter_map(|call| state.agent_quiet_secs(call.agent_id(), now)).min()?;
    Some(if quiet < 20 { "Thinking".to_owned() } else { format!("Quiet for {}", format_duration_secs(quiet)) })
}

impl Outline {
    /// Shows the run in `area`. Returns what was clicked.
    pub fn show(&mut self, ui: &mut Ui, scene: &Scene<'_>, folded: &HashSet<TaskId>, state: &AppState, area: Rect) -> (Option<Clicked>, Option<Action>) {
        let p = scene.look.p;
        let card_radius = if scene.replay_time.is_some() {
            let r = crate::ui::CARD_RADIUS as u8;
            CornerRadius { nw: 0, ne: 0, sw: r, se: r }
        } else {
            CornerRadius::same(crate::ui::CARD_RADIUS as u8)
        };
        ui.painter().rect_filled(scene.view, card_radius, p.surface0);
        // A click beside the lines takes the selection back.
        let beside = ui.interact(scene.view, ui.scope_id().with("outline"), Sense::click());
        let mut clicked = beside.clicked().then_some(Clicked { task: None, is_double: false });
        let mut action = None;
        if area.width() < 80.0 || area.height() < 40.0 {
            return (clicked, action);
        }
        self.watch(scene, ui.input(|i| i.time));
        let area = area.with_max_x(area.right().min(area.left() + WIDEST));
        let lines = lines(scene.tasks, scene.root, folded);
        let columns = Columns::new(area.width() - 12.0);
        let mut body = area;
        if !columns.is_narrow() {
            self.show_captions(ui, &p, Rect::from_min_size(area.min, vec2(area.width() - 12.0, ui_row(22.0))), columns);
            body.min.y += ui_row(26.0);
        }
        let height = ui_row(if columns.is_narrow() { 46.0 } else { 31.0 });
        let reveal = self.reveal.take().and_then(|id| lines.iter().position(|line| line.id == id));
        let now_time = ui.input(|i| i.time);
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(body));
            ui.spacing_mut().item_spacing.y = 0.0;
            let scroll = egui::ScrollArea::vertical().id_salt(("hive_outline", scene.root)).auto_shrink([false, false]);
            scroll.show_viewport(ui, |ui, seen| {
                let (all, _) = ui.allocate_exact_size(vec2((body.width() - 12.0).max(1.0), height * lines.len() as f32), Sense::hover());
                let place = |at: usize| Rect::from_min_size(pos2(all.left(), all.top() + at as f32 * height), vec2(all.width(), height));
                if let Some(at) = reveal {
                    ui.scroll_to_rect(place(at).expand2(vec2(0.0, height)), None);
                }
                let from = (seen.top() / height).floor().max(0.0) as usize;
                let to = ((seen.bottom() / height).ceil().max(0.0) as usize).min(lines.len());
                for (at, line) in lines.iter().enumerate().take(to).skip(from) {
                    let (touched, wish) = self.show_line(ui, scene, folded, state, line, place(at), columns, now_time, menu_open);
                    clicked = touched.or(clicked.take());
                    action = wish.or(action.take());
                }
            });
        });
        (clicked, action)
    }

    fn show_captions(&self, ui: &Ui, p: &Palette, rect: Rect, columns: Columns) {
        let font = ui_font(Weight::Medium, 11.0);
        let painter = ui.painter();
        let y = rect.center().y;
        let say = |x: f32, text: &str| {
            let galley = cached_no_wrap_galley(painter, text, font.clone(), p.foreground_muted);
            painter.galley(pos2(rect.left() + x, y - galley.size().y * 0.5), galley, p.foreground_muted);
        };
        say(8.0, "Task");
        for (x, text) in [(columns.role, "Role"), (columns.state, "State"), (columns.now, "Now")] {
            if let Some(x) = x {
                say(x, text);
            }
        }
        let galley = cached_no_wrap_galley(painter, "Time", font, p.foreground_muted);
        painter.galley(pos2(rect.left() + columns.time - galley.size().x, y - galley.size().y * 0.5), galley, p.foreground_muted);
        painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.border));
    }

    /// Notes what changed since the last frame.
    fn watch(&mut self, scene: &Scene<'_>, time: f64) {
        // What is there when the page opens did not just happen.
        let is_first = self.seen.is_empty();
        self.seen.retain(|id, _| scene.cards.contains_key(id));
        for (id, card) in scene.cards {
            let new = (card.status, if is_first { f64::NEG_INFINITY } else { time });
            let seen = self.seen.entry(*id).or_insert(new);
            if seen.0 != card.status {
                *seen = new;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_line(
        &self,
        ui: &mut Ui,
        scene: &Scene<'_>,
        folded: &HashSet<TaskId>,
        state: &AppState,
        line: &Line,
        rect: Rect,
        columns: Columns,
        now_time: f64,
        menu_open: bool,
    ) -> (Option<Clicked>, Option<Action>) {
        let (p, look) = (&scene.look.p, scene.look);
        let (task, card) = (&scene.tasks[&line.id], &scene.cards[&line.id]);
        let is_live = scene.replay_time.is_none();
        let is_root = line.id == scene.root;
        let is_selected = scene.selected == Some(line.id);
        let resp = ui.interact(rect, ui.scope_id().with(("line", line.id)), Sense::click());
        crate::render_cache::record_widget(&resp);
        crate::render_cache::record_tooltip_rect(rect);
        resp.widget_info(|| {
            let queen = if is_root { "Queen, " } else { "" };
            let label = format!("{queen}{}, {}, {}", task.title, card.role.label(), card.text);
            WidgetInfo::selected(egui::Role::Button, true, is_selected, label)
        });
        let mut clicked = resp.clicked().then(|| Clicked { task: Some(line.id), is_double: resp.double_clicked() });
        let mut action = None;
        if is_live {
            let is_folded = (!task.children.is_empty()).then(|| folded.contains(&line.id));
            action = task_menu::show(ui, &resp, state, line.id, task_menu::ChatTarget::Task, is_folded);
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let has_menu = crate::ui::widgets::has_open_menu(ui, &resp);
        let is_hot = has_menu || resp.hovered() || resp.has_focus() || (!menu_open && ui.rect_contains_pointer(rect));

        // The ground of a line says whether it is chosen, needs the user or has just changed.
        let painter = ui.painter().clone();
        let ground = rect.shrink2(vec2(0.0, 1.0));
        let row_radius = if p.classic_controls() { 0 } else if p.winxp { 3 } else { 6 };
        let needs_user = card.group == Group::NeedsYou;
        let row_p = p.when_selected(is_selected);
        if is_selected {
            crate::ui::widgets::paint_selection(&painter, p, ground, row_radius, crate::ui::widgets::selected_fill(p));
        } else {
            if needs_user && !is_hot {
                painter.rect_filled(ground, CornerRadius::same(row_radius), card.tint.gamma_multiply(0.09));
            }
            crate::ui::widgets::paint_hover(ui, p, resp.id, ground, CornerRadius::same(row_radius), is_hot);
        }
        crate::ui::widgets::paint_focus_ring(ui, p, ground, &resp);
        let since = self.seen.get(&line.id).map_or(f64::INFINITY, |(_, at)| now_time - at);
        if is_live && since < GLOW && crate::motion::is_on() {
            let fade = (1.0 - since / GLOW) as f32;
            painter.rect_filled(ground, CornerRadius::same(row_radius), card.tint.gamma_multiply(0.26 * fade * fade));
            crate::motion::next_frame(ui.ctx());
        }

        // The time, and the way to the chat while the pointer is here.
        let first = if columns.is_narrow() { rect.top() + ui_row(15.5) } else { rect.center().y };
        let below_edge = rect.left() + columns.time;
        let mut edge = below_edge;
        if is_hot && is_live && let Some(open) = task_menu::open_chat(state, line.id, task_menu::ChatTarget::Task) {
            let size = ui_row(24.0);
            let spot = Rect::from_center_size(pos2(edge + ui_row(18.0), rect.center().y), Vec2::splat(size));
            let chat = ui.scope_builder(UiBuilder::new().max_rect(spot), |ui| {
                IconButton::new(Icon::MessageSquare, "Open agent chat")
                    .small()
                    .tooltip_palette(p)
                    .show(ui, &row_p)
                    .clicked()
            });
            if chat.inner {
                clicked = None;
                action = Some(open);
            }
        }
        let right = |x: f32, text: &str, y: f32| {
            let galley = cached_no_wrap_galley(&painter, text, ui_mono(11.5), row_p.foreground_muted);
            painter.galley(pos2(x - galley.size().x, y - galley.size().y * 0.5), galley.clone(), row_p.foreground_muted);
            galley.size().x
        };
        if !card.time.is_empty() {
            edge -= right(edge, &card.time, first) + 10.0;
        }

        let end = columns.role.or(columns.state).map_or(edge, |x| rect.left() + x - 14.0);
        let max_depth = ((end - rect.left() - 96.0).max(0.0) / INDENT).floor() as usize;
        let visual_depth = line.depth.min(max_depth);
        self.draw_guides(&painter, look, line, visual_depth, rect, first);

        let mut x = rect.left() + 8.0 + INDENT * visual_depth as f32;
        if !task.children.is_empty() {
            let is_folded = folded.contains(&line.id);
            let caret = Rect::from_center_size(pos2(x + 6.0, first), Vec2::splat(ui_row(20.0)));
            let fold = ui.interact(caret, ui.scope_id().with(("fold", line.id)), Sense::click());
            fold.widget_info(|| {
                let verb = if is_folded { "Show" } else { "Hide" };
                WidgetInfo::labeled(egui::Role::Button, true, format!("{verb} the subtasks of {}", task.title))
            });
            let ink = if fold.hovered() || fold.has_focus() { row_p.foreground } else { row_p.foreground_muted };
            crate::ui::widgets::paint_focus_ring(ui, p, caret, &fold);
            paint_icon(ui, if is_folded { Icon::ChevronRight } else { Icon::ChevronDown }, pos2(x + 6.0, first), 14.0, ink);
            if fold.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                clicked = None;
                action = Some(Action::Fold(line.id));
            }
        } else {
            let dot_tint = if is_selected { row_p.status_text(card.tint, row_p.surface1) } else { look.text(card.tint) };
            painter.circle_filled(pos2(x + 6.0, first), 2.2, dot_tint);
        }
        x += 20.0;

        let weight = if is_root { Weight::SemiBold } else if task.children.is_empty() { Weight::Regular } else { Weight::Medium };
        let is_over = matches!(card.group, Group::Done) && !is_root || card.is_paused;
        let ink = if is_over { row_p.foreground_muted } else { row_p.foreground };
        let hidden = (card.hidden > 0).then(|| format!("+{}", card.hidden));
        let extra = if hidden.is_some() { ui_row(34.0) } else { 0.0 };
        let title_font = ui_font(weight, 13.5);
        let title_room = end - x - extra;
        let wide = text(&painter, pos2(x, first), &task.title, title_font.clone(), ink, title_room);
        if let Some(hidden) = hidden {
            text(&painter, pos2(x + wide + 8.0, first), &hidden, ui_mono(11.0), row_p.foreground_muted, extra);
        }

        let row_bg = if is_selected { row_p.surface1 } else { p.surface0 };
        let tint = row_p.status_text(card.tint, row_bg);
        let quiet = card.spiders.is_empty() && matches!(card.group, Group::Waiting);
        let state_ink = if quiet { row_p.foreground_muted } else { tint };
        let role = if is_root { "Queen" } else { card.role.label() };
        let small = |weight| ui_font(weight, 12.0);
        if let Some(role_x) = columns.role {
            text(&painter, pos2(rect.left() + role_x, first), role, small(Weight::Regular), row_p.foreground_muted, ui_row(92.0));
        }
        // The sign says the same as the colour. Returns how wide both are.
        let show_state = |at: Pos2, room: f32| {
            paint_icon(ui, card.icon, at + vec2(6.0, 0.0), 12.0, state_ink);
            19.0 + text(&painter, at + vec2(19.0, 0.0), &card.text, small(Weight::Medium), state_ink, room - 19.0)
        };
        let note_text = if is_live && (task.children.is_empty() || task.status.is_terminal() || !card.spiders.is_empty()) {
            now(state, task, line.id, card)
        } else {
            None
        };
        let mut note_room = 0.0_f32;
        if let (Some(state_x), Some(now_x)) = (columns.state, columns.now) {
            let state_x = rect.left() + state_x;
            show_state(pos2(state_x, first), now_x - columns.state.unwrap_or(0.0) - 14.0);
            let now_x = rect.left() + now_x;
            note_room = edge - now_x - 6.0;
            if let Some(note) = &note_text {
                text(&painter, pos2(now_x, first), note, small(Weight::Regular), row_p.foreground_muted, note_room);
            } else if !task.children.is_empty() {
                draw_tally(&painter, scene, task, pos2(now_x, first), note_room);
            }
        } else {
            let below = first + ui_row(18.0);
            let wide = show_state(pos2(x, below), below_edge - x);
            note_room = below_edge - x - wide - 10.0;
            if let Some(note) = &note_text {
                text(&painter, pos2(x + wide + 10.0, below), note, small(Weight::Regular), row_p.foreground_muted, note_room);
            }
        }
        if resp.hovered() && !menu_open {
            let title_clipped = !task.title.is_empty()
                && cached_no_wrap_galley(&painter, &task.title, title_font, ink).size().x > title_room + 1.0;
            let note_clipped = note_text.as_ref().is_some_and(|note| {
                note_room < 12.0 || cached_no_wrap_galley(&painter, note, small(Weight::Regular), row_p.foreground_muted).size().x > note_room + 1.0
            });
            if title_clipped || note_clipped {
                let mut tip_lines = vec![(task.title.clone(), false)];
                if let Some(note) = note_text {
                    tip_lines.push((note, false));
                }
                lines_tooltip(resp, p, &tip_lines);
            }
        }
        (clicked, action)
    }

    /// The lines that lead from a parent to its subtasks.
    fn draw_guides(&self, painter: &egui::Painter, look: &Look, line: &Line, depth: usize, rect: Rect, first: f32) {
        let color = if look.p.high_contrast || look.p.eink {
            look.p.tree_guide
        } else {
            look.coat.honey.gamma_multiply(if look.p.dark { 0.42 } else { 0.62 })
        };
        let stroke = Stroke::new(1.0, color);
        let x = |level: usize| rect.left() + 14.0 + INDENT * level as f32;
        for above in 1..depth {
            if line.goes_on >> above.min(127) & 1 == 1 {
                painter.vline(x(depth - 1 - above), rect.y_range(), stroke);
            }
        }
        if depth > 0 {
            let x = x(depth - 1);
            let turn = 6.0;
            if line.goes_on & 1 == 1 {
                painter.vline(x, rect.y_range(), stroke);
            } else {
                painter.vline(x, rect.top()..=first - turn, stroke);
            }
            let bend = [pos2(x, first - turn), pos2(x, first), pos2(x + turn, first)];
            painter.add(egui::epaint::QuadraticBezierShape::from_points_stroke(bend, false, Color32::TRANSPARENT, stroke));
            painter.hline(x + turn..=x + INDENT - 6.0, first, stroke);
        }
    }
}

/// Writes one line of text from `at`, which is half way up, and cuts it at `room`. Returns how wide it is.
fn text(painter: &egui::Painter, at: Pos2, text: &str, font: FontId, ink: Color32, room: f32) -> f32 {
    if room < 12.0 || text.is_empty() {
        return 0.0;
    }
    let galley = truncated_galley(painter, text, font, ink, room);
    let wide = galley.size().x;
    painter.galley(pos2(at.x, at.y - galley.size().y * 0.5), galley, ink);
    wide
}

/// One mark for each subtask, in the colour of its state.
fn draw_tally(painter: &egui::Painter, scene: &Scene<'_>, task: &Task, at: Pos2, room: f32) {
    let count = task.children.len();
    let wide = ((room.min(180.0) + 3.0) / count as f32 - 3.0).min(18.0);
    if wide < 2.0 {
        return;
    }
    for (i, id) in task.children.iter().enumerate() {
        let status = scene.tasks[id].status;
        let color = match (scene.cards.get(id), status) {
            (Some(card), _) if card.group != Group::Waiting => card.group.tint(scene.look),
            (None, Status::Closed) => scene.look.done,
            (None, Status::Failed) => scene.look.failed,
            (None, Status::AwaitingApproval) => scene.look.asks,
            _ => crate::ui::widgets::neutral_fill(&scene.look.p),
        };
        let mark = Rect::from_min_size(pos2(at.x + i as f32 * (wide + 3.0), at.y - 2.0), vec2(wide, 4.0));
        painter.rect_filled(mark, 2.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spydr::Spydr;

    #[test]
    fn lines_go_down_the_tree_and_know_which_levels_go_on() {
        let mut spydr = Spydr::default();
        let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
        let root = spydr.submit(&Draft { title: "t".into(), ..Draft::default() }, place);
        let first = spydr.grow(root, &["a", "b"]);
        let second = spydr.grow(first[0], &["c", "d"]);
        let all = lines(spydr.tasks(), root, &HashSet::new());
        let line = |id, depth, goes_on| Line { id, depth, goes_on };
        assert_eq!(all, [
            line(root, 0, 0),
            line(first[0], 1, 0b1),
            line(second[0], 2, 0b11),
            line(second[1], 2, 0b10),
            line(first[1], 1, 0),
        ]);
        assert_eq!(order(spydr.tasks(), root, &HashSet::from([first[0]])), [root, first[0], first[1]]);
    }

    #[test]
    fn columns_never_overlap_and_a_narrow_page_has_none() {
        for width in [300.0, 420.0, 700.0, 900.0, 1180.0] {
            let columns = Columns::new(width);
            let all: Vec<f32> = [columns.role, columns.state, columns.now].into_iter().flatten().chain([columns.time]).collect();
            assert!(all.windows(2).all(|pair| pair[1] - pair[0] >= 90.0), "{width}: {columns:?}");
            assert_eq!(columns.is_narrow(), width < 500.0);
        }
    }
}
