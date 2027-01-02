//! Low-power front panel. Each numbered switch selects the agent whose lamps are above it.

mod dump;

use super::{BANK_SIZE, Colors, Groove, bank_picker, bank_start, change_volume, fade_out, grooves, next_mood, set_sound, show_label};
use crate::band::{MAX_VOLUME, TURN, Touch};
use crate::motion;
use crate::protocol::AgentStatus;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::ui::widgets::{tooltip, truncated_galley};
use egui::{Align2, Color32, CursorIcon, FontId, Id, Mesh, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use fastframe_fonts::Weight;

const PAPER: Color32 = Color32::from_rgb(238, 232, 213);
const STEEL: Color32 = Color32::from_rgb(166, 172, 165);
const WELL: Color32 = Color32::from_rgb(12, 15, 16);
const AMBER: Color32 = Color32::from_rgb(255, 175, 63);
const RED: Color32 = Color32::from_rgb(255, 85, 51);

/// Colours of what is printed on the faceplate, which is black on dark themes and cream on light ones.
#[derive(Clone, Copy)]
struct Plate {
    ink: Color32,
    /// The numbers of empty channels, and "No agents".
    unused: Color32,
    line: Color32,
    group: Color32,
    /// An agent that waits for an answer, and a label under the pointer.
    alert: Color32,
    hover: Color32,
    hover_ink: Color32,
    shadow: u8,
}

impl Plate {
    const DARK: Self = Self {
        ink: PAPER,
        unused: Color32::from_gray(137),
        line: STEEL,
        group: Color32::from_gray(80),
        alert: AMBER,
        hover: Color32::from_gray(59),
        hover_ink: Color32::WHITE,
        shadow: 149,
    };
    const LIGHT: Self = Self {
        ink: Color32::from_rgb(38, 34, 29),
        unused: Color32::from_rgb(97, 91, 77),
        line: Color32::from_rgb(128, 120, 102),
        group: Color32::from_rgb(178, 169, 147),
        alert: Color32::from_rgb(128, 58, 0),
        hover: Color32::from_rgb(209, 200, 175),
        hover_ink: Color32::from_rgb(38, 34, 29),
        shadow: 70,
    };

    fn new(dark: bool) -> &'static Self {
        if dark { &Self::DARK } else { &Self::LIGHT }
    }
}

const ACTIVITIES: [(Touch, &str); 8] = [
    (Touch::Look, "READ"),
    (Touch::Edit, "EDIT"),
    (Touch::Run, "RUN"),
    (Touch::Think, "THINK"),
    (Touch::Write, "WRITE"),
    (Touch::Ask, "ASK"),
    (Touch::Done, "DONE"),
    (Touch::Fail, "FAIL"),
];

fn rocker(p: &Painter, at: Pos2, height: f32, on: bool) {
    let h = height.min(19.0);
    let base = Rect::from_center_size(at, vec2(h * 1.9, h));
    p.rect_filled(base.translate(vec2(0.0, 1.0)), 3, Color32::from_gray(91));
    p.rect_filled(base, 3, Color32::from_gray(6));
    let side = if on { 1.0 } else { -1.0 };
    let face = Rect::from_center_size(at + vec2(side * h * 0.38, 0.0), vec2(h * 0.94, h - 5.0));
    p.rect_filled(face, 2, if on { PAPER } else { STEEL });
    fade_out(p, face.shrink(0.5), Color32::from_white_alpha(55), Color32::from_black_alpha(64));
    let notch = at - vec2(side * h * 0.48, 0.0);
    p.rect_filled(
        Rect::from_center_size(notch, vec2(h * 0.28, h * 0.5)),
        1,
        if on { AMBER } else { Color32::from_gray(52) },
    );
    for i in [-1.0, 0.0, 1.0] {
        let x = face.center().x + i * 3.0;
        p.vline(x, face.shrink(2.0).y_range(), Stroke::new(1.0, Color32::from_black_alpha(95)));
    }
}

pub(super) fn toggle_width(ui: &Ui) -> f32 {
    let text_w = ui.painter().layout_no_wrap("Potato".to_owned(), ui_font(Weight::Medium, 12.5), Color32::PLACEHOLDER).size().x;
    (text_w + 54.0).max(94.0)
}

pub(super) fn toggle(ui: &mut Ui, state: &AppState, rect: Rect, colors: &Colors) -> bool {
    let resp = ui.interact(rect, Id::unique("vibe_potato"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let on = state.vibe.is_potato();
    let hot = resp.hovered() || resp.has_focus();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, "Potato mode"));
    let color = if on || hot { colors.text } else { colors.muted };
    crate::ui::widgets::paint_hover(ui, &state.palette, resp.id, rect, egui::CornerRadius::same(6), hot);
    crate::ui::widgets::paint_focus_ring(ui, &state.palette, rect, &resp);
    ui.painter().text(
        rect.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        "Potato",
        ui_font(Weight::Medium, 12.5),
        color,
    );
    rocker(ui.painter(), rect.right_center() - vec2(23.0, 0.0), 18.0, on);
    let tip = if motion::is_calm() {
        "Potato mode is kept on in Zen Mode."
    } else if on {
        "Turn off Potato mode"
    } else {
        "Potato mode. Use a low-power front panel instead of the record."
    };
    tooltip(resp, &state.palette, tip, Some("P")).clicked()
}

pub(super) fn mic(ui: &mut Ui, state: &mut AppState, center: Pos2, colors: &Colors) {
    let p = ui.painter();
    if let Some(hardware) = &state.vibe.panel {
        p.image(hardware.parts.id(), Rect::from_center_size(center, vec2(53.0, 53.0)), part(8), Color32::WHITE);
    } else {
        p.circle_filled(center + vec2(0.0, 1.0), 24.0, STEEL);
        p.circle_filled(center, 24.0, WELL);
    }
    let key = Colors { label: if state.dictation.is_recording() { RED } else { AMBER }, ..*colors };
    show_label(ui, state, center, 20.0, false, &key);
}

fn lights(groove: &Groove, clock: f64) -> [f32; ACTIVITIES.len()] {
    let mut levels = ACTIVITIES.map(|(touch, _)| match (groove.status, touch) {
        (AgentStatus::NeedsInput, Touch::Ask) | (AgentStatus::Failed, Touch::Fail) => 1.0,
        _ => 0.0,
    });
    for note in groove.notes.iter().rev() {
        let age = clock - note.at;
        if age >= TURN {
            break;
        }
        if age < 0.0 {
            continue;
        }
        if let Some(i) = ACTIVITIES.iter().position(|c| c.0 == note.touch)
            && levels[i] == 0.0
        {
            levels[i] = if motion::is_on() { 0.38 + 0.62 * (1.0 - age as f32 / 2.0).max(0.0) } else { 0.65 };
        }
    }
    levels
}

const STRIP: usize = 112;
const PART: usize = 200;
const ATLAS_HEIGHT: usize = PART + STRIP;

/// Blender renders shared by the panel, switches and lamps.
pub(super) struct Hardware {
    dark: bool,
    case: egui::TextureHandle,
    trim: egui::TextureHandle,
    parts: egui::TextureHandle,
}

impl Hardware {
    #[cfg(test)]
    pub(super) fn is_dark(&self) -> bool {
        self.dark
    }

    fn load(ctx: &egui::Context, dark: bool) -> Self {
        let metal = |name, bytes: &[u8], cream: bool| {
            let mut image = image::load_from_memory(bytes).expect("Vibe panel").into_rgb8();
            if cream {
                paint_cream(&mut image);
            }
            let size = [image.width() as usize, image.height() as usize];
            ctx.load_texture(name, egui::ColorImage::from_rgb(size, image.as_raw()), egui::TextureOptions::LINEAR)
        };
        Self {
            dark,
            case: metal("vibe-case", include_bytes!("../../../assets/vibe/case.jpg"), !dark),
            trim: metal("vibe-trim", include_bytes!("../../../assets/vibe/trim.jpg"), false),
            parts: ctx.load_texture("vibe-parts", parts(), egui::TextureOptions::LINEAR),
        }
    }
}

/// Paints the black faceplate of `case.jpg` cream. The render's wear stays visible, and so does its dark seam.
fn paint_cream(case: &mut image::RgbImage) {
    const LEFT: u32 = 82;
    const TOP: u32 = 30;
    const RIGHT: u32 = 1970;
    const BOTTOM: u32 = 1171;
    for y in TOP..BOTTOM {
        for x in LEFT..RIGHT {
            let pixel = case.get_pixel_mut(x, y);
            let [r, g, b] = pixel.0.map(f32::from);
            let wear = ((r + g + b) / 3.0 - 9.0).clamp(0.0, 40.0) / 40.0;
            // The frame above and to the left shades the edge of the plate.
            let edge = (x - LEFT).min(y - TOP) as f32;
            let light = (0.93 + 0.07 * wear) * (1.0 - 0.28 * (-edge / 9.0).exp());
            pixel.0 = [236.0, 228.0, 206.0].map(|v| (v * light) as u8);
        }
    }
}

fn parts() -> egui::ColorImage {
    let raw =
        image::load_from_memory(include_bytes!("../../../assets/vibe/parts.webp")).expect("Vibe controls").into_rgba8();
    let width = 9 * PART;
    let mut raw = raw.into_raw();
    raw.resize(width * ATLAS_HEIGHT * 4, 0);
    let mut atlas = egui::ColorImage::from_rgba_unmultiplied([width, ATLAS_HEIGHT], &raw);
    let pixels = atlas.pixels_mut();
    // Precompute the lens and spill at eight levels so the lamp bank stays a single draw.
    for i in 0..8 {
        let power = i as f32 / 7.0;
        for y in 0..STRIP {
            for x in 0..STRIP {
                let v = (vec2(x as f32 + 0.5, y as f32 + 0.5) / STRIP as f32 - vec2(0.5, 0.5)) * 4.0;
                let r = v.length();
                let mut color = Color32::TRANSPARENT;
                if r <= 1.0 {
                    let xy = (v * 0.5 + vec2(0.5, 0.5)) * (PART - 1) as f32;
                    let src = xy.y as usize * width + PART * 6 + xy.x as usize;
                    color = pixels[src].lerp_to_gamma(pixels[src + PART], power);
                }
                let glow = (1.0 - r * 0.5).max(0.0).powi(3) * power;
                let [red, green, blue, alpha] = color.to_array();
                pixels[(PART + y) * width + i * STRIP + x] = Color32::from_rgba_premultiplied(
                    red.saturating_add((198.0 * glow) as u8),
                    green.saturating_add((54.0 * glow) as u8),
                    blue.saturating_add((8.0 * glow) as u8),
                    alpha,
                );
            }
        }
    }
    atlas
}

fn part(index: usize) -> Rect {
    let left = index as f32 / 9.0;
    Rect::from_min_size(pos2(left, 0.0), vec2(1.0 / 9.0, PART as f32 / ATLAS_HEIGHT as f32))
}

fn lamp(mesh: &mut Mesh, at: Pos2, diameter: f32, level: f32) {
    let frame = (level * 7.0).round().clamp(0.0, 7.0);
    let w = STRIP as f32 / (9 * PART) as f32;
    let uv = Rect::from_min_max(pos2(frame * w, PART as f32 / ATLAS_HEIGHT as f32), pos2((frame + 1.0) * w, 1.0));
    mesh.add_rect_with_uv(Rect::from_center_size(at, vec2(1.0, 1.0) * diameter * 2.2), uv, Color32::WHITE);
}

fn chassis(p: &Painter, texture: egui::TextureId, rect: Rect, dark: bool) -> Rect {
    if dark {
        p.rect_filled(rect.translate(vec2(0.0, 5.0)), 5, Color32::from_black_alpha(155));
    } else {
        let shadow = egui::Shadow { offset: [0, 5], blur: 18, spread: 0, color: Color32::from_black_alpha(70) };
        p.add(shadow.as_shape(rect, 2));
    }
    p.image(texture, rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    if !dark {
        // The scratches along the rim are nearly white and would break its outline.
        p.rect_stroke(rect, 0, Stroke::new(1.5, Color32::from_rgb(12, 50, 78)), StrokeKind::Inside);
    }
    rect.shrink2(rect.size() * vec2(45.0 / 1090.0, 21.0 / 642.0))
}

const WINE: Color32 = Color32::from_rgb(140, 25, 50);

fn header(p: &Painter, mesh: &mut Mesh, rect: Rect, state: &AppState, c: &Colors, banks: bool) {
    let y = rect.center().y;
    let cell = (rect.height() * 0.57).min(rect.width() * 0.028);
    let boundary = rect.left() + rect.width() * 0.182;
    let brand = "hexu";
    let left = (rect.left() + boundary - cell * brand.len() as f32) * 0.5;
    let texture = state.vibe.panel.as_ref().unwrap().trim.id();
    p.image(texture, rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 0.227)), Color32::WHITE);
    let letter_font = Weight::Medium.font_id(ui_px(cell * 0.85).min(cell * 0.88));
    for (i, letter) in brand.chars().enumerate() {
        let at = pos2(left + cell * (i as f32 + 0.5), y);
        p.rect_stroke(Rect::from_center_size(at, vec2(cell, cell)), 0, Stroke::new(1.0, PAPER), StrokeKind::Middle);
        p.text(at - vec2(0.0, 1.0), Align2::CENTER_CENTER, letter, letter_font.clone(), PAPER);
    }
    let mut content_left = boundary + 0.51 * cell;
    if !banks || rect.width() >= 640.0 {
        let title_font = Weight::Bold.font_id(ui_px(cell * 1.03).min(rect.height() * 0.68));
        let title_galley = p.layout_no_wrap("vibe/11".to_owned(), title_font, PAPER);
        let title_w = title_galley.size().x;
        p.galley(pos2(content_left, y - title_galley.size().y * 0.5), title_galley, PAPER);
        content_left += title_w + 14.0;
    }
    if banks {
        let x = if rect.width() < 640.0 { 0.42 } else { 0.49 };
        content_left = content_left.max(rect.left() + rect.width() * x + ui_row(72.0));
    }
    let input = state.dictation.is_recording();
    let level = if input { state.dictation.energy } else { state.vibe.band.level() };
    let step = (rect.width() * 0.015).min(16.0);
    let meter = rect.right() - step * 13.0;
    let meter_font = FontId::monospace(ui_px(11.0).min(rect.height() * 0.48));
    let meter_label = if input { "MIC" } else { "OUT" };
    let meter_galley = p.layout_no_wrap(meter_label.to_owned(), meter_font, PAPER);
    let meter_label_left = meter - step - meter_galley.size().x;
    p.galley(pos2(meter_label_left, y - meter_galley.size().y * 0.5), meter_galley, PAPER);
    for i in 0..12 {
        lamp(mesh, pos2(meter + i as f32 * step, y), step * 0.61, (level.sqrt() * 12.0 - i as f32).clamp(0.0, 1.0));
    }
    let bpm = c.mood.key_for(state.vibe.band.style()).bpm;
    let mood = format!("{}   {bpm} BPM", c.mood.label().to_uppercase());
    let mood_font = FontId::monospace(ui_px(12.0).min(rect.height() * 0.52));
    let mood_galley = p.layout_no_wrap(mood, mood_font, PAPER);
    let mood_right = meter_label_left - 18.0;
    if mood_right - mood_galley.size().x >= content_left {
        p.galley(pos2(mood_right - mood_galley.size().x, y - mood_galley.size().y * 0.5), mood_galley, PAPER);
    }
}

fn registers(ui: &mut Ui, mesh: &mut Mesh, rect: Rect, state: &AppState) {
    let plate = Plate::new(state.palette.dark);
    let t = state.vibe.band.tally();
    let p = ui.painter();
    let width = rect.width() / 4.0;
    let counts = [("READS", t.looks), ("EDITS", t.edits), ("RUNS", t.runs), ("DONE", t.finished)];
    for (i, (name, n)) in counts.into_iter().enumerate() {
        let area = rect.with_min_x(rect.left() + i as f32 * width).with_max_x(rect.left() + (i + 1) as f32 * width);
        let y = rect.center().y;
        let size = ui_px((width / 16.0).clamp(10.0, 13.0)).min(rect.height() * 0.52);
        p.text(area.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, name, FontId::monospace(size), plate.ink);
        p.text(
            area.right_center() - vec2(8.0, 0.0),
            Align2::RIGHT_CENTER,
            format!("{n:03}"),
            FontId::monospace(size + 1.0),
            plate.ink,
        );
        let step = (width - 7.8 * size) / 8.5;
        if step >= 4.5 {
            for b in 0..8 {
                let x = area.center().x + (b as f32 - 3.5) * step + size * 0.45;
                lamp(mesh, pos2(x, y), (step * 0.62).min(11.0), ((n >> (7 - b)) & 1) as f32);
            }
        }
        if i > 0 {
            p.vline(area.left(), area.shrink(7.0).y_range(), Stroke::new(1.0, plate.line));
        }
        if step >= 4.5 {
            let resp = ui.interact(area, Id::unique(("vibe_register", name)), Sense::hover());
            tooltip(resp, &state.palette, "The lamps show the low eight bits of the count.", None);
        }
    }
    p.hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, plate.line));
}

fn controls(ui: &mut Ui, state: &mut AppState, mesh: &mut Mesh, area: Rect, c: &Colors, now: f64) {
    let plate = Plate::new(state.palette.dark);
    let button = area.width() / 5.0;
    let size = (area.height() * 0.75).min(button * 0.88).min(57.0);
    let label = ui_px((button * 0.22).clamp(9.0, 11.5)).min(button * 0.28).min(area.height() * 0.24);
    let sound = state.vibe.is_sound_on();
    let volume = state.vibe.band.volume();
    let vol_down = format!("Lower volume ({volume}/{MAX_VOLUME})");
    let vol_up = format!("Raise volume ({volume}/{MAX_VOLUME})");
    let sound_tip = if sound { "Mute music" } else { "Unmute music" };
    let mood_tip = format!("Mood: {}", c.mood.label());
    let keys = [
        ("VOL−", vol_down.as_str(), "↓"),
        ("VOL+", vol_up.as_str(), "↑"),
        ("SOUND", sound_tip, "M"),
        ("MOOD", mood_tip.as_str(), "V"),
    ];
    for (i, (name, tip, key)) in keys.into_iter().enumerate() {
        let x = area.left() + button * (i as f32 + 0.5);
        let hit = Rect::from_center_size(pos2(x, area.center().y), vec2(button, area.height()));
        let resp = ui
            .interact(hit, Id::unique(("vibe_lever", name)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| {
            if i == 2 {
                egui::WidgetInfo::selected(egui::Role::Button, true, sound, tip)
            } else {
                egui::WidgetInfo::labeled(egui::Role::Button, true, tip)
            }
        });
        crate::ui::widgets::paint_focus_ring(ui, &state.palette, hit.shrink(2.0), &resp);
        let color = if resp.hovered() || resp.has_focus() { plate.alert } else { plate.ink };
        ui.painter().text(pos2(x, area.top() + label), Align2::CENTER_CENTER, name, FontId::monospace(label), color);
        let on = if i == 2 { sound } else { resp.is_pointer_button_down_on() };
        let at = pos2(x, area.center().y + label * 0.65);
        let rect = Rect::from_center_size(at, vec2(size, size));
        let shadow = Color32::from_black_alpha(plate.shadow.min(128));
        ui.painter().circle_filled(at + vec2(size * 0.055, size * 0.065), size * 0.31, shadow);
        mesh.add_rect_with_uv(rect, part(4 + usize::from(on)), Color32::WHITE);
        if tooltip(resp, &state.palette, tip, Some(key)).clicked() {
            match i {
                0 => change_volume(state, -1, now),
                1 => change_volume(state, 1, now),
                2 => set_sound(state, !sound),
                _ => next_mood(state),
            }
        }
    }
    mic(ui, state, area.right_center() - vec2(button * 0.5, 0.0), c);
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, stage: Rect, c: &Colors, now: f64) {
    let all = grooves(state);
    let offset = bank_start(&all, state.selected_agent_id.as_deref());
    let channels = &all[offset..(offset + BANK_SIZE).min(all.len())];
    let clock = state.vibe.band.now();
    let p = ui.painter().clone();
    let dark = state.palette.dark;
    let plate = Plate::new(dark);
    if state.vibe.panel.as_ref().is_some_and(|hardware| hardware.dark != dark) {
        state.vibe.panel = None;
    }
    let hardware = state.vibe.panel.get_or_insert_with(|| Hardware::load(ui.ctx(), dark));
    let mut mesh = Mesh::with_texture(hardware.parts.id());
    let glass = hardware.trim.id();
    let size = vec2((stage.width() - 34.0).clamp(390.0, 1090.0), (stage.height() - 18.0).clamp(218.0, 744.0));
    let case = chassis(&p, hardware.case.id(), Rect::from_center_size(stage.center(), size), dark);
    let dump_h = if case.height() < 292.0 { 22.0 } else { (case.height() * 0.26).min(188.0) };
    let face = case.with_max_y(case.bottom() - dump_h);
    let head = (face.height() * 0.112).clamp(25.0, 54.0);
    let foot = (face.height() * 0.186).clamp(53.0, 99.0);
    let register_h = if face.height() < 298.0 { 0.0 } else { (face.height() * 0.092).min(52.0) };
    let inset = (face.width() * 0.02).min(22.0);
    let banks = all.len() > BANK_SIZE;
    let strip = face.with_max_y(face.top() + head);
    header(&p, &mut mesh, strip, state, c, banks);
    let mut chosen = if banks {
        let x = if strip.width() < 640.0 { 0.42 } else { 0.49 };
        bank_picker(ui, state, &all, offset, pos2(strip.left() + strip.width() * x, strip.center().y))
    } else {
        None
    };
    let inner = face.shrink2(vec2(inset, 0.0)).with_min_y(face.top() + head);
    if register_h > 0.0 {
        registers(ui, &mut mesh, inner.with_max_y(inner.top() + register_h), state);
    }
    let grid = inner.with_min_y(inner.top() + register_h).with_max_y(inner.bottom() - foot);
    let split = grid.left() + grid.width() * 0.635;
    let pitch = (grid.height() - 8.0) / (ACTIVITIES.len() + 2) as f32;
    let font = ui_px((pitch * 0.63).clamp(9.0, 12.5)).min(pitch * 0.78);
    let mono_font = FontId::monospace(font);
    let start = grid.left() + font * 4.6;
    let step = (split - start - 6.0) / BANK_SIZE as f32;
    let y = |i: usize| grid.top() + 4.0 + pitch * (i as f32 + 0.5);
    let x = |i: usize| start + step * (i as f32 + 0.5);
    let line = Stroke::new(1.0, plate.line.gamma_multiply(0.8));
    p.vline(split, grid.top()..=inner.bottom() - 5.0, line);
    p.hline(grid.x_range(), grid.bottom(), line);
    for i in [2, 5, 8] {
        p.vline(start + step * i as f32, grid.shrink(6.0).y_range(), Stroke::new(1.0, plate.group));
    }
    let labels = ["SEL", "BUSY"].into_iter().chain(ACTIVITIES.map(|(_, name)| name));
    for (i, label) in labels.enumerate() {
        p.text(pos2(grid.left() + 5.0, y(i)), Align2::LEFT_CENTER, label, mono_font.clone(), plate.ink);
    }
    for i in 0..BANK_SIZE {
        let channel = channels.get(i);
        let selected = channel.is_some_and(|g| state.selected_agent_id.as_ref() == Some(&g.id));
        let row = Rect::from_min_max(pos2(split + 5.0, y(i) - pitch * 0.5), pos2(grid.right(), y(i) + pitch * 0.5));
        let col = Rect::from_min_max(pos2(x(i) - step * 0.5, grid.top()), pos2(x(i) + step * 0.5, inner.bottom()));
        let mut hover = false;
        let mut levels = [0.0; ACTIVITIES.len() + 2];
        if let Some(g) = channel {
            let name = ui.interact(row, Id::unique(("vibe_channel", &g.id)), Sense::click());
            // The key does the same as the name and takes no keyboard focus of its own.
            let key = ui.interact(col, Id::unique(("vibe_paddle", &g.id)), Sense::CLICK);
            name.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &g.title));
            let focus_resp = name.clone();
            for resp in [name, key] {
                hover |= resp.hovered() || resp.has_focus();
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                if tooltip(resp, &state.palette, &g.title, None).clicked() {
                    chosen = Some(g.id.clone());
                }
            }
            levels[0] = f32::from(selected);
            levels[1] = f32::from(g.status == AgentStatus::Running);
            levels[2..].copy_from_slice(&lights(g, clock));
            if selected || hover {
                p.rect_filled(row, 0, if selected { WINE } else { plate.hover });
            }
            if focus_resp.has_focus() {
                let focus_p = if selected {
                    Palette { border_focus: PAPER, ..state.palette }
                } else {
                    state.palette
                };
                crate::ui::widgets::paint_focus_ring(ui, &focus_p, row, &focus_resp);
            }
            let left = row.left() + font * 2.85;
            let ink = match (g.status == AgentStatus::NeedsInput, selected) {
                // The selected row is dark red on both plates.
                (true, true) => AMBER,
                (false, true) => PAPER,
                (true, false) => plate.alert,
                (false, false) => plate.ink,
            };
            let text = truncated_galley(
                &p,
                &g.title,
                g.font((pitch * 0.7).clamp(10.0, 14.0), selected),
                ink,
                (row.right() - left - 3.0).max(10.0),
            );
            p.galley(pos2(left, y(i) - text.size().y * 0.5), text, ink);
        }
        let ink = if selected || hover {
            plate.hover_ink
        } else if channel.is_some() {
            plate.ink
        } else {
            plate.unused
        };
        let on_row = if selected { Color32::WHITE } else { ink };
        let number = format!("{:02}", offset + i + 1);
        p.text(row.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, &number, mono_font.clone(), on_row);
        p.text(pos2(x(i), grid.bottom() + font), Align2::CENTER_CENTER, number, mono_font.clone(), ink);
        for (j, level) in levels.into_iter().enumerate() {
            lamp(&mut mesh, pos2(x(i), y(j)), (pitch * 0.69).min(step * 0.60), level);
        }
        let orange = (i + 1) / 3 % 2 == 0;
        let tint = if channel.is_none() {
            // Darker keys would stand out on the cream plate, so there they fade into it.
            if dark { Color32::from_gray(122) } else { Color32::WHITE.gamma_multiply(0.4) }
        } else if hover || selected {
            Color32::WHITE
        } else {
            Color32::from_gray(217)
        };
        let switch = col.with_min_y(grid.bottom() + font * 1.65).with_max_y(inner.bottom() - foot * 0.07);
        let tile = 2 * usize::from(orange) + usize::from(selected);
        if dark || channel.is_some() {
            p.rect_filled(switch.translate(vec2(1.5, 2.5)), 3, Color32::from_black_alpha(plate.shadow));
        }
        mesh.add_rect_with_uv(switch, part(tile), tint);
    }
    p.text(pos2(grid.left() + 5.0, inner.bottom() - foot * 0.42), Align2::LEFT_CENTER, "SEL", mono_font.clone(), plate.ink);
    if channels.is_empty() {
        let ink = if dark { STEEL } else { plate.unused };
        p.text(pos2(split + font * 3.3, y(0)), Align2::LEFT_CENTER, "No agents", mono_font, ink);
    }
    controls(ui, state, &mut mesh, inner.with_min_x(split).with_min_y(grid.bottom()), c, now);
    p.add(mesh);
    let display = case.with_min_y(face.bottom());
    // Keep the CRT's corner screws round as the glass stretches across the rack.
    let edge = (display.height() * 0.09).max(5.0);
    let seams = [display.left(), display.left() + edge, display.right() - edge, display.right()];
    let u = [0.0, 0.03, 0.97, 1.0];
    for i in 0..3 {
        let pane = display.with_min_x(seams[i]).with_max_x(seams[i + 1]);
        let uv = Rect::from_min_max(pos2(u[i], 0.228), pos2(u[i + 1], 1.0));
        p.image(glass, pane, uv, Color32::WHITE);
    }
    dump::show(ui, state, display, &all, clock);
    if let Some(id) = chosen {
        state.vibe.pointer_moved = now;
        state.select_agent(id);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::band::Note;
    use crate::theme::contrast;

    #[test]
    fn print_is_readable_on_both_faceplates() {
        let bytes = include_bytes!("../../../assets/vibe/case.jpg");
        let mut case = image::load_from_memory(bytes).unwrap().into_rgb8();
        for dark in [true, false] {
            if !dark {
                paint_cream(&mut case);
            }
            let plate = Plate::new(dark);
            // Numbers without an agent are dimmer on the black plate.
            let unused = if dark { 3.5 } else { 4.5 };
            for (x, y) in (120..1930).step_by(90).flat_map(|x| (70..1130).step_by(90).map(move |y| (x, y))) {
                let [r, g, b] = case.get_pixel(x, y).0;
                let ground = Color32::from_rgb(r, g, b);
                assert!(contrast(plate.ink, ground) >= 7.0, "ink at {x},{y}, dark: {dark}");
                assert!(contrast(plate.alert, ground) >= 4.5, "alert at {x},{y}, dark: {dark}");
                assert!(contrast(plate.unused, ground) >= unused, "unused at {x},{y}, dark: {dark}");
            }
            assert!(contrast(plate.hover_ink, plate.hover) >= 7.0);
            assert!(contrast(plate.alert, plate.hover) >= 4.5);
        }
    }

    #[test]
    fn lamps_follow_the_beat_and_hold_unresolved_status() {
        let mut groove = Groove {
            id: "a".into(),
            title: "Agent".into(),
            color: AMBER,
            status: AgentStatus::Running,
            notes: [Note { at: 4.0, touch: Touch::Edit, weight: 1.0, hz: 440.0, pan: 0.0 }].into(),
        };
        let off = [0.0; ACTIVITIES.len()];
        assert_eq!(lights(&groove, 3.9), off);
        assert!(lights(&groove, 4.0)[1] > 0.0);
        assert_eq!(lights(&groove, 4.0 + TURN), off);
        groove.status = AgentStatus::NeedsInput;
        assert_eq!(lights(&groove, 100.0)[5], 1.0);
        groove.status = AgentStatus::Failed;
        assert_eq!(lights(&groove, 100.0)[7], 1.0);
    }
}
