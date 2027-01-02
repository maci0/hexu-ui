//! The selected channel's activity buffer, in 16-byte little-endian records.

use super::{ACTIVITIES, AMBER, Groove};
use crate::band::{Note, Touch};
use crate::state::AppState;
use crate::theme::{Palette, ui_px};
use crate::ui::widgets::tooltip;
use egui::{Align2, Color32, CursorIcon, FontId, Id, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::fmt::Write;

const PHOSPHOR: Color32 = Color32::from_rgb(118, 233, 162);
const DIM: Color32 = Color32::from_rgb(87, 161, 122);

fn text_record(text: &str) -> [u8; 16] {
    let mut bytes = [0; 16];
    let n = bytes.len().min(text.len());
    bytes[..n].copy_from_slice(&text.as_bytes()[..n]);
    bytes
}

fn activity(touch: Touch) -> &'static str {
    ACTIVITIES.iter().find(|(t, _)| *t == touch).map_or("START", |(_, name)| name)
}

fn record(note: &Note) -> [u8; 16] {
    let name = activity(note.touch);
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&((note.at * 1000.0).round() as u32).to_le_bytes());
    bytes[4..6].copy_from_slice(&(note.hz.round() as u16).to_le_bytes());
    bytes[6] = (255.0 * note.weight).round() as u8;
    bytes[7] = (127.0 * note.pan).round() as i8 as u8;
    bytes[8..8 + name.len()].copy_from_slice(name.as_bytes());
    bytes
}

fn columns(bytes: &[u8]) -> (String, String) {
    let mut hex = String::with_capacity(49);
    let mut ascii = String::with_capacity(16);
    for (i, &byte) in bytes.iter().enumerate() {
        if i == 8 {
            hex.push(' ');
        }
        write!(hex, "{byte:02X} ").unwrap();
        ascii.push(if byte.is_ascii_graphic() || byte == b' ' { byte as char } else { '.' });
    }
    (hex, ascii)
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, rect: Rect, channels: &[Groove], now: f64) {
    let index = channels.iter().position(|g| Some(&g.id) == state.selected_agent_id.as_ref()).unwrap_or(0);
    let live = channels.get(index);
    let hold = &mut state.vibe.held_dump;
    if hold.as_ref().is_some_and(|(g, _)| live.is_none_or(|l| l.id != g.id)) {
        *hold = None;
    }
    let response = ui.interact(
        rect,
        Id::unique("vibe_dump"),
        if live.is_some() { Sense::click() } else { Sense::hover() },
    );
    if let Some(source) = live {
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let crt_p = Palette { border_focus: PHOSPHOR, ..state.palette };
        crate::ui::widgets::paint_focus_ring(ui, &crt_p, rect.shrink(2.0), &response);
        if response.clicked() {
            *hold = if hold.is_some() { None } else { Some((source.clone(), now)) };
        }
        let tip = if hold.is_some() { "Click to resume" } else { "Click to hold" };
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, hold.is_some(), "Hold the notes")
        });
        let tip = format!("{tip} · Time (ms), frequency (Hz), velocity, pan, activity");
        tooltip(response, &state.palette, &tip, None);
    }
    let (source, clock) = hold.as_ref().map_or((live, now), |(g, at)| (Some(g), *at));
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let area = rect.shrink2(vec2((rect.width() * 0.032).max(17.0), rect.height() * 0.058));
    let compact = area.height() < 55.0;
    let wide = area.width() >= 735.0 && !compact;
    let bytes = if area.width() < 485.0 { 8 } else { 16 };
    let cells = if wide {
        98.0
    } else if bytes == 8 {
        49.0
    } else {
        82.0
    };
    let fit = area.width() / (cells * 0.63);
    let size = ui_px(fit.clamp(9.5, 14.0)).min(fit.max(9.5));
    let font = FontId::monospace(size);
    let unit = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    let pitch = size * 1.35;
    let rows = if compact { 1 } else { (((area.height() - 5.0) / pitch).floor() as usize).saturating_sub(1).max(1) };
    let top = area.center().y - (rows as f32 - f32::from(compact)) * pitch * 0.5;
    let at = |x: f32, row: usize| pos2(area.left() + unit * x, top + row as f32 * pitch);
    let write = |x, row, value: &str, ink| {
        p.text(at(x, row), Align2::LEFT_CENTER, value, font.clone(), ink);
    };
    let mode = if hold.is_some() { "HOLD" } else { "LIVE" };
    let status = if hold.is_some() { AMBER } else { PHOSPHOR };
    let ascii = if bytes == 8 { 32.0 } else { 57.0 };
    let side = if bytes == 8 { 42.0 } else { 76.0 };
    let count = source.map_or(0, |g| g.notes.partition_point(|n| n.at <= clock));
    let agent = source.map_or("NO AGENT", |g| g.title.as_str());
    let channel = if source.is_some() { index + 1 } else { 0 };
    if !compact {
        write(0.0, 0, "ADDR", DIM);
        let labels = "00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F";
        write(6.0, 0, &labels[..if bytes == 8 { 23 } else { 48 }], DIM);
        write(ascii, 0, &format!("ASCII {channel:02}"), DIM);
    }
    let start = (count + 1).saturating_sub(rows);
    for row in start..=count {
        let data = if row == 0 {
            text_record(agent)
        } else {
            record(&source.unwrap().notes[row - 1])
        };
        let y = row - start + usize::from(!compact);
        let newest = row == count;
        let ink = if newest { Color32::from_rgb(191, 255, 194) } else { PHOSPHOR };
        if newest {
            let bar = Rect::from_center_size(pos2(area.center().x, at(0.0, y).y), vec2(area.width() + 8.0, pitch));
            p.rect_filled(bar.with_max_x(at(side - 1.0, y).x), 1, Color32::from_rgb(14, 52, 36));
        }
        let offset = if bytes == 8 && row != 0 { 8 } else { 0 };
        let (hex, text) = columns(&data[offset..offset + bytes]);
        write(0.0, y, &format!("{:04X}", row * 16 + offset), if newest { AMBER } else { DIM });
        write(6.0, y, &hex, ink);
        write(ascii, y, &text, ink);
    }
    if wide {
        p.vline(at(side - 1.0, 0).x, area.shrink(8.0).y_range(), Stroke::new(1.0, DIM));
        write(side + 1.0, 0, &format!("MEM {channel:02}"), DIM);
        let value = |row, text: &str, ink| {
            p.text(pos2(area.right() - 10.0, at(side, row).y), Align2::RIGHT_CENTER, text, font.clone(), ink);
        };
        value(0, mode, status);
        if let Some(n) = source.and_then(|g| g.notes.get(count.checked_sub(1)?)) {
            let data = record(n);
            let decoded = [
                ("TIME", format!("{} ms", (n.at * 1000.0).round() as u32)),
                ("FREQ", format!("{:.0} Hz", n.hz)),
                ("VEL", data[6].to_string()),
                ("PAN", format!("{:+}", data[7] as i8)),
                ("ADDR", format!("{:04X}", count * 16)),
                ("OP", activity(n.touch).to_owned()),
            ];
            for (i, (name, data)) in decoded.iter().take(rows).enumerate() {
                write(side + 1.0, i + 1, name, DIM);
                value(i + 1, data, PHOSPHOR);
            }
        } else {
            write(side + 1.0, 1, "WAIT", PHOSPHOR);
        }
    } else {
        write(side, 0, mode, status);
    }
    if !compact {
        let pane = area.expand2(vec2(3.0, 0.0));
        super::fade_out(&p, pane, Color32::from_rgba_unmultiplied(146, 217, 201, 16), Color32::TRANSPARENT);
        for i in (0..pane.height() as usize).step_by(3) {
            p.hline(pane.x_range(), pane.top() + i as f32, Stroke::new(0.75, Color32::from_black_alpha(38)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_bytes_match_the_ascii_and_registers() {
        let note = Note { at: 1.0, hz: 440.0, weight: 1.0, pan: -1.0, touch: Touch::Edit };
        let (hex, ascii) = columns(&record(&note));
        assert_eq!(hex, "E8 03 00 00 B8 01 FF 81  45 44 49 54 00 00 00 00 ");
        assert_eq!(ascii, "........EDIT....");
        assert_eq!(columns(&text_record("øλ")).1, "................");
    }
}
