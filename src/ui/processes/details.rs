//! What is known about one process, shown under its row.

use super::{disk_text, format_cpu, format_memory, format_rate, format_uptime, net_split};
use crate::display::home_relative;
use crate::processes::ProcessInfo;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    cached_no_wrap_galley, copy_button_at, neutral_fill, paint_cached_text, row_galley_top,
};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, CornerRadius, Galley, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::path::Path;
use std::sync::Arc;

const LINE_HEIGHT: f32 = 24.0;
const PAD: f32 = 6.0;
const COPY_SIZE: f32 = 24.0;
/// With less room for the values, the command has the full width and no label.
const NARROW: f32 = 280.0;
/// Command lines can have thousands of characters. The copy button copies all of them.
const COMMAND_ROWS: usize = 6;
const COMMAND_CHARS: usize = 2000;

struct Line {
    /// Empty for a further value of the line above.
    label: &'static str,
    value: String,
    is_code: bool,
    /// The name of the copy button and the text it copies.
    copy: Option<(&'static str, String)>,
}

impl Line {
    const fn text(label: &'static str, value: String) -> Self {
        Self { label, value, is_code: false, copy: None }
    }

    const fn code(label: &'static str, value: String, name: &'static str, copied: String) -> Self {
        Self { label, value, is_code: true, copy: Some((name, copied)) }
    }
}

/// The name of a process with its arguments.
pub(crate) fn command_line(info: &ProcessInfo) -> String {
    format!("{} {}", info.name, info.args.trim()).trim_end().to_owned()
}

fn lines_of(info: &ProcessInfo, started_by: Option<String>) -> Vec<Line> {
    lines_of_with_parent(info, started_by, false)
}

fn lines_of_with_parent(info: &ProcessInfo, started_by: Option<String>, show_parent: bool) -> Vec<Line> {
    let command = command_line(info);
    let shown = command.chars().take(COMMAND_CHARS).collect();
    let mut lines = vec![Line::code("Command", shown, "Copy command", command)];
    if let Some(folder) = info.live_cwd.as_deref().filter(|folder| !folder.is_empty()) {
        let shown = home_relative(Path::new(folder));
        lines.push(Line::code("Folder", shown, "Copy folder path", folder.to_owned()));
    }
    let pid = info.pid.to_string();
    lines.push(Line { copy: Some(("Copy PID", pid.clone())), ..Line::text("PID", pid) });
    if show_parent && info.parent > 0 {
        let ppid = info.parent.to_string();
        lines.push(Line { copy: Some(("Copy PPID", ppid.clone())), ..Line::text("PPID", ppid) });
    }
    if let Some(agent) = started_by {
        lines.push(Line::text("Started by", agent));
    }
    if let Some(uptime) = format_uptime(info.started_at) {
        lines.push(Line::text("Running for", uptime));
    }
    if info.threads > 0 {
        lines.push(Line::text("Threads", info.threads.to_string()));
    }
    if info.disk.total() >= 512 {
        lines.push(Line::text("Disk", disk_text(info.disk)));
    }
    if info.net.total() >= 512 {
        lines.push(Line::text("Network", net_split(info.net.rx, info.net.tx)));
    }
    if info.gpu >= 0.5 || info.vram > 0 {
        let mut text = format_cpu(info.gpu);
        if info.vram > 0 {
            text.push_str(&format!(", {}", format_memory(info.vram)));
        }
        lines.push(Line::text("GPU", text));
    }
    push_list(&mut lines, "Listens on", &info.listening_ports, 6, |port| {
        let url = format!("http://localhost:{port}");
        Line::code("", format!("localhost:{port}"), "Copy address", url)
    });
    push_list(&mut lines, "Connected to", &info.active_connections, 4, |connection| {
        let remote = connection.remote.clone();
        let shown = match connection.rate.total() {
            0 => remote.clone(),
            rate => format!("{remote} ({})", format_rate(rate)),
        };
        Line::code("", shown, "Copy address", remote)
    });
    let open_files = if cfg!(windows) { "Open handles" } else { "Open files" };
    let mut label = open_files;
    if info.open_fds > 0 {
        lines.push(Line::text(open_files, info.open_fds.to_string()));
        label = "";
    }
    push_list(&mut lines, label, &info.open_scratch_paths, 2, |path| {
        Line::code("", home_relative(Path::new(path)), "Copy path", path.clone())
    });
    lines
}

/// Adds a line for each of the first `most` items, and one with the number of the others.
fn push_list<T>(
    lines: &mut Vec<Line>,
    label: &'static str,
    items: &[T],
    most: usize,
    line: impl Fn(&T) -> Line,
) {
    let first = lines.len();
    lines.extend(items.iter().take(most).map(line));
    if items.len() > most {
        lines.push(Line::text("", format!("and {} more", items.len() - most)));
    }
    if let Some(line) = lines.get_mut(first) {
        line.label = label;
    }
}

/// Shows the details of `info` in a box whose text starts `inset` from its left edge. Returns the box.
pub(crate) fn show_process_details(
    ui: &mut Ui,
    p: &Palette,
    info: &ProcessInfo,
    started_by: Option<String>,
    inset: f32,
    radius: CornerRadius,
) -> Rect {
    show_process_details_inner(ui, p, info, started_by, inset, radius, false)
}

/// Shows process details including parent PID when known.
pub(crate) fn show_process_details_with_parent(
    ui: &mut Ui,
    p: &Palette,
    info: &ProcessInfo,
    started_by: Option<String>,
    inset: f32,
    radius: CornerRadius,
) -> Rect {
    show_process_details_inner(ui, p, info, started_by, inset, radius, true)
}

fn show_process_details_inner(
    ui: &mut Ui,
    p: &Palette,
    info: &ProcessInfo,
    started_by: Option<String>,
    inset: f32,
    radius: CornerRadius,
    show_parent: bool,
) -> Rect {
    let mut lines = lines_of_with_parent(info, started_by, show_parent);
    let label_font = ui_font(Weight::Regular, 12.0);
    let label_width = |line: &Line| {
        if line.label.is_empty() {
            return 0.0;
        }
        cached_no_wrap_galley(ui.painter(), line.label, label_font.clone(), p.foreground_muted)
            .size()
            .x
    };
    let labels = lines.iter().map(label_width).fold(0.0, f32::max).ceil() + 16.0;
    let width = ui.available_width();
    let room = (width - inset - labels - 8.0).max(0.0);
    let is_narrow = room < ui_row(NARROW);
    if is_narrow {
        lines[0].label = "";
    }
    // The indent and the room of a value.
    let place = |i: usize, line: &Line| {
        let copy_w = if line.copy.is_some() { COPY_SIZE } else { 0.0 };
        if i == 0 && is_narrow {
            (0.0, (width - inset - 8.0 - copy_w).max(24.0))
        } else {
            (labels, (room - copy_w).max(24.0))
        }
    };
    let values: Vec<Arc<Galley>> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| layout_value(ui, p, line, place(i, line).1))
        .collect();

    // A further row of a wrapped value adds its own height to the line.
    let line_height = ui_row(LINE_HEIGHT);
    let height_of = |value: &Galley| {
        let first = value.rows.first().map_or(0.0, |row| row.height());
        (line_height + value.size().y - first).ceil().max(line_height)
    };
    let height = values.iter().map(|value| height_of(value)).sum::<f32>() + 2.0 * PAD;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return rect;
    }
    ui.painter()
        .rect_filled(rect, radius, neutral_fill(p).gamma_multiply(0.65));
    let mut top = rect.top() + PAD;
    for (i, (line, value)) in lines.iter().zip(values).enumerate() {
        let cy = top + line_height * 0.5;
        top += height_of(&value);
        let at = Pos2::new(rect.left() + inset, cy);
        if !line.label.is_empty() {
            paint_cached_text(
                ui.painter(),
                at,
                Align2::LEFT_CENTER,
                line.label,
                label_font.clone(),
                p.foreground_muted,
            );
        }
        let left = at.x + place(i, line).0;
        let right = left + value.size().x;
        let value_at = Pos2::new(left, row_galley_top(ui.painter(), cy, &value));
        ui.painter().galley(value_at, value, p.foreground);
        if let Some((name, text)) = &line.copy {
            let max_cx = (rect.right() - 4.0 - COPY_SIZE * 0.5).max(rect.left() + COPY_SIZE * 0.5);
            let center = Pos2::new((right.ceil() + 4.0 + COPY_SIZE * 0.5).min(max_cx), cy);
            let button = Rect::from_center_size(center, Vec2::splat(COPY_SIZE));
            copy_button_at(ui, p, button, resp.id.with((info.pid, info.started, i)), name, text);
        }
    }
    rect
}

fn layout_value(ui: &Ui, p: &Palette, line: &Line, width: f32) -> Arc<Galley> {
    let font_id = if line.is_code { ui_mono(12.0) } else { ui_font(Weight::Regular, 12.0) };
    let format = TextFormat { font_id, color: p.foreground, ..Default::default() };
    let mut job = LayoutJob::single_section(line.value.clone(), format);
    job.wrap = TextWrapping { max_width: width, max_rows: COMMAND_ROWS, ..Default::default() };
    ui.painter().layout_job(job)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{DiskUse, NetConnection, NetUse, Owner};

    fn process() -> ProcessInfo {
        ProcessInfo {
            live_cwd: Some("/repo".into()),
            pid: 42,
            parent: 1,
            started: 1,
            started_at: 0,
            name: "node".into(),
            args: " server.js ".into(),
            owner: Owner::Paseo,
            cpu: 0.0,
            memory: 0,
            disk: DiskUse::default(),
            net: NetUse::default(),
            gpu: 0.0,
            vram: 0,
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 0,
            open_fds: 0,
        }
    }

    fn texts(info: &ProcessInfo) -> Vec<(&'static str, String)> {
        lines_of(info, None).into_iter().map(|line| (line.label, line.value)).collect()
    }

    #[test]
    fn only_what_is_known_has_a_line() {
        let command = ("Command", "node server.js".to_owned());
        let expected = [command, ("Folder", "/repo".to_owned()), ("PID", "42".to_owned())];
        assert_eq!(texts(&process()), expected);
    }

    #[test]
    fn a_list_names_its_first_line_and_counts_what_is_left_out() {
        let connection = |host: usize| NetConnection { remote: format!("10.0.0.{host}:443"), ..Default::default() };
        let info = ProcessInfo {
            listening_ports: vec![5173],
            active_connections: (1..=6).map(connection).collect(),
            ..process()
        };
        let lines = texts(&info);
        let expected = [
            ("Listens on", "localhost:5173"),
            ("Connected to", "10.0.0.1:443"),
            ("", "10.0.0.2:443"),
            ("", "10.0.0.3:443"),
            ("", "10.0.0.4:443"),
            ("", "and 2 more"),
        ];
        let shown: Vec<_> = lines[3..].iter().map(|(label, value)| (*label, value.as_str())).collect();
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_long_command_is_cut_and_copied_whole() {
        let info = ProcessInfo { args: "x ".repeat(5000), ..process() };
        let line = lines_of(&info, None).remove(0);
        assert_eq!(line.value.chars().count(), COMMAND_CHARS);
        assert_eq!(line.copy.map(|(_, text)| text), Some(command_line(&info)));

        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut heights = Vec::new();
        for info in [&process(), &info] {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(320.0);
                let rect = show_process_details(ui, &state.palette, info, None, 20.0, CornerRadius::ZERO);
                heights.push(rect.height());
            });
            out.textures_delta.clear();
        }
        let extra = heights[1] - heights[0];
        assert!(extra > 60.0 && extra < 120.0, "{heights:?}");
    }

    #[test]
    fn narrow_details_keep_copy_buttons_inside_the_card() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let info = ProcessInfo {
            args: "very-long-argument-without-spaces-for-narrow-drawer".into(),
            ..process()
        };
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(140.0);
            let rect = show_process_details(ui, &state.palette, &info, None, 20.0, CornerRadius::ZERO);
            assert!(rect.width() <= 140.5);
            assert!(rect.height() >= ui_row(LINE_HEIGHT) * 3.0);
        });
        out.textures_delta.clear();
    }
}
