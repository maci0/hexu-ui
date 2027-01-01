use super::*;
use crate::macos9;
use egui::emath::GuiRounding as _;
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    static ART_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_art_build() {
    ART_BUILDS.with(|c| c.set(c.get() + 1));
}

pub(super) const NIGHT: Color32 = Color32::from_rgb(23, 24, 51);
pub(super) const GILT: Color32 = Color32::from_rgb(255, 212, 134);

fn rect_bits(r: Rect) -> [u32; 4] {
    [r.min.x.to_bits(), r.min.y.to_bits(), r.max.x.to_bits(), r.max.y.to_bits()]
}

fn tess_key(p: &Painter) -> (u32, bool) {
    let ctx = p.ctx();
    (ctx.pixels_per_point().to_bits(), ctx.tessellation_options(|o| o.feathering))
}

fn translated_mesh(base: &Mesh, offset: Vec2) -> Mesh {
    let mut mesh = base.clone();
    mesh.translate(offset);
    mesh
}

pub(super) fn trim(p: &Painter, r: Rect, color: Color32) {
    outline(p, r, 3, 1.0, color);
    outline(p, r.shrink(4.0), 2, 1.0, color.gamma_multiply(0.4));
    let mut mesh = Mesh::default();
    for corner in [r.left_top(), r.left_bottom(), r.right_top(), r.right_bottom()] {
        let d = r.center() - corner;
        let at = corner + vec2(d.x.signum(), d.y.signum()) * 5.0;
        mesh.add_colored_rect(Rect::from_center_size(at, Vec2::splat(5.0)), color);
    }
    p.add(Shape::mesh(mesh));
}

pub(super) fn valley(p: &Painter, r: Rect) {
    type Key = ([u32; 4], (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (rect_bits(r), tess_key(p));
    let mesh = CACHE.with_borrow_mut(|slot| {
        if let Some((k, m)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(m);
        }
        let sky = Color32::from_rgb(34, 33, 79);
        let sunset = Color32::from_rgb(216, 120, 119);
        let horizon = r.top() + r.height() * 0.68;
        let mut shapes = Vec::with_capacity(160);
        for i in 0..32 {
            let t = i as f32 / 32.0;
            let y = |k: f32| (r.top() + k * (horizon - r.top())).round();
            shapes.push(Shape::rect_filled(
                r.with_min_y(y(t)).with_max_y(y(t + 1.0 / 32.0)),
                0,
                sky.lerp_to_gamma(sunset, t * t),
            ));
        }
        shapes.push(Shape::rect_filled(r.with_min_y(horizon), 0, NIGHT));
        let moon = r.min + vec2(r.width() * 0.14, r.height() * 0.15);
        let size = (r.height() * 0.052).min(42.0);
        for i in [1.65, 1.32, 1.0] {
            shapes.push(Shape::circle_filled(moon, size * i, GILT.gamma_multiply(if i > 1.0 { 0.09 } else { 1.0 })));
        }
        for i in 0..100 {
            let pos = (r.min + vec2(r.width() * chance(i * 2), (horizon - r.top()) * chance(i * 2 + 1))).round();
            let star = GILT.gamma_multiply(0.3 + chance(i + 54) * 0.6);
            shapes.push(Shape::rect_filled(Rect::from_center_size(pos, Vec2::splat(2.0)), 0, star));
            if i % 9 == 0 {
                shapes.push(Shape::line_segment([pos - Vec2::Y * 4.0, pos + Vec2::Y * 4.0], Stroke::new(1.0, star)));
                shapes.push(Shape::line_segment([pos - Vec2::X * 3.0, pos + Vec2::X * 3.0], Stroke::new(1.0, star)));
            }
        }
        // Stair-stepped ridges behind the party.
        let mut ridges = Mesh::default();
        for (layer, shade) in
            [Color32::from_rgb(102, 69, 116), Color32::from_rgb(63, 49, 92), NIGHT].into_iter().enumerate()
        {
            let step = (r.width() / 200.0).ceil().max(4.0);
            for i in 0..(r.width() / step).ceil() as u32 {
                let x = i as f32 * step;
                let phase = i as f32 * 0.12 + 5.0 * layer as f32;
                let ridge = phase.sin() * 0.08 + (phase * 2.6).cos() * 0.03 + chance(i) * 0.018;
                let y = horizon + (ridge - 0.10 + layer as f32 * 0.11) * r.height();
                let rect = Rect::from_min_max(pos2(r.left() + x, y.round()), pos2(r.left() + x + step, r.bottom()));
                ridges.add_colored_rect(rect, shade);
            }
        }
        shapes.push(Shape::mesh(ridges));
        let baked = Arc::new(tessellated(p.ctx(), Shape::Vec(shapes)));
        #[cfg(test)]
        note_art_build();
        *slot = Some((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn finder(p: &Painter, l: &Layout, pal: Palette) {
    let desk = Color32::from_rgb(69, 119, 132);
    let frame = l.grid.expand(6.0).with_min_y(l.grid.top() - ui_row(36.0));
    let bar = frame.shrink(6.0).with_max_y(l.grid.top() - 4.0);
    let title_galley = cached_no_wrap_galley(p, "Agent disks", ui_font(Weight::Bold, 14.0), pal.foreground);
    let title_w = title_galley.size().x;
    type Key = ([u32; 4], [u32; 4], u32, Color32, u32);
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let ppp = p.ctx().pixels_per_point();
    let key = (rect_bits(l.field), rect_bits(l.grid), title_w.to_bits(), pal.foreground, ppp.to_bits());
    let mesh = CACHE.with_borrow_mut(|slot| {
        if let Some((k, m)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(m);
        }
        let w = 1.0 / ppp;
        let align = |r: Rect| r.round_to_pixels(ppp);
        let mut m = Mesh::default();
        m.add_colored_rect(l.field, desk);
        m.add_colored_rect(frame.translate(vec2(3.0, 4.0)), pal.foreground);
        macos9::bevel(&mut m, align(frame), macos9::FACE, false, w);
        let gap = title_w * 0.5 + 12.0;
        let center = bar.center().x;
        for side in [bar.with_max_x(center - gap), bar.with_min_x(center + gap)] {
            let side = align(side);
            if !side.is_positive() {
                continue;
            }
            for i in 0..6 {
                let y = side.center().y + (i as f32 - 2.5) * 3.0 - w;
                let line = align(Rect::from_min_size(Pos2::new(side.left(), y), Vec2::new(side.width(), w)));
                m.add_colored_rect(line, macos9::RIDGE);
                m.add_colored_rect(line.translate(Vec2::new(0.0, w)), macos9::PAPER);
            }
        }
        macos9::bevel(&mut m, align(l.grid.expand(2.0)), macos9::PAPER, true, w);
        let baked = Arc::new(m);
        *slot = Some((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::Mesh(mesh));
    let pos = Align2::CENTER_CENTER.anchor_size(bar.center(), title_galley.size()).min;
    p.galley(pos, title_galley, pal.foreground);
}

pub(super) fn mac(p: &Painter, at: Pos2, b: &Body, color: Color32, pal: Palette) {
    let rect = |x, y, w, h| Rect::from_min_size(at + vec2(x, y), vec2(w, h));
    let ink = pal.foreground;
    let ppp = p.ctx().pixels_per_point();
    let w = 1.0 / ppp;
    let align = |r: Rect| r.round_to_pixels(ppp);
    let mut base = Mesh::default();
    base.add_colored_rect(rect(-21.0, 26.0, 50.0, 4.0), ink.gamma_multiply(0.2));
    macos9::bevel(&mut base, align(rect(-21.0, 18.0, 42.0, 10.0)), macos9::TRACK, false, w);
    macos9::bevel(&mut base, align(rect(-24.0, -28.0, 48.0, 52.0)), macos9::FACE, false, w);
    p.add(Shape::mesh(base));
    outline(p, rect(-24.0, -28.0, 48.0, 52.0), 2, 1.0, ink);
    macos9::frame(p, rect(-19.0, -22.0, 38.0, 31.0), ink, true);
    p.rect_filled(rect(-16.0, -19.0, 32.0, 25.0), 2, color.lerp_to_gamma(macos9::PAPER, 0.64));
    let mut face = Mesh::default();
    for x in [-7.0, 5.0] {
        face.add_colored_rect(
            rect(x, -14.0, 2.0, if b.archived || b.status == AgentStatus::Idle { 2.0 } else { 5.0 }),
            ink,
        );
    }
    face.add_colored_rect(rect(-5.0, -2.0, 10.0, 2.0), ink);
    for x in [-7.0, 5.0] {
        let y = if b.status == AgentStatus::Failed { 0.0 } else { -4.0 };
        face.add_colored_rect(rect(x, y, 2.0, 2.0), ink);
    }
    face.add_colored_rect(rect(2.0, 14.0, 16.0, 2.0), ink);
    face.add_colored_rect(rect(-17.0, 13.0, 5.0, 5.0), color);
    p.add(Shape::mesh(face));
}

pub(super) fn rack(p: &Painter, l: &Layout, pal: Palette) {
    type Key = ([u32; 4], [u32; 4], usize, [Color32; 5], (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (
        rect_bits(l.field),
        rect_bits(l.grid),
        l.rows,
        [pal.surface0, pal.surface3, pal.border_accent, pal.foreground_extra_muted, pal.border],
        tess_key(p),
    );
    let mesh = CACHE.with_borrow_mut(|slot| {
        if let Some((k, m)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(m);
        }
        let mut shapes = Vec::with_capacity(8 + l.rows * 14);
        shapes.push(Shape::rect_filled(l.field, 0, pal.surface0));
        for x in [l.grid.left() - 12.0, l.grid.right() + 12.0] {
            let rail = Rect::from_center_size(pos2(x, l.grid.center().y), vec2(17.0, l.grid.height()));
            shapes.push(Shape::rect_filled(rail, 3, pal.surface3));
            shapes.push(Shape::rect_stroke(rail, 3, Stroke::new(1.0, pal.border_accent), StrokeKind::Inside));
            for row in 0..l.rows {
                let r = l.slot(row).shrink(14.0);
                for y in [r.top(), r.bottom()] {
                    let at = pos2(x, y);
                    shapes.push(Shape::circle_filled(at, 5.0, pal.surface0));
                    shapes.push(Shape::circle_filled(at, 3.5, pal.foreground_extra_muted));
                    let d = vec2(2.0, -2.0);
                    shapes.push(Shape::line_segment([at - d, at + d], Stroke::new(1.0, pal.surface0)));
                }
            }
        }
        for i in 0..l.rows {
            let r = l.slot(i).shrink(2.0);
            shapes.push(Shape::rect_stroke(r, 2, Stroke::new(1.0, pal.border), StrokeKind::Inside));
        }
        let baked = Arc::new(tessellated(p.ctx(), Shape::Vec(shapes)));
        #[cfg(test)]
        note_art_build();
        *slot = Some((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn vents(p: &Painter, at: Pos2, pal: Palette) {
    type Key = (Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (pal.surface0, tess_key(p));
    let base = CACHE.with_borrow_mut(|slot| {
        if let Some((k, m)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(m);
        }
        let shapes: Vec<Shape> = (0..11)
            .map(|i| {
                let c = Pos2::new(i as f32 * 6.0, 0.0);
                Shape::rect_filled(Rect::from_center_size(c, vec2(3.0, 30.0)), 2, pal.surface0)
            })
            .collect();
        let baked = Arc::new(tessellated(p.ctx(), Shape::Vec(shapes)));
        *slot = Some((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::mesh(translated_mesh(&base, at.to_vec2())));
}

pub(super) fn meter(p: &Painter, r: Rect, value: Option<f32>, pal: Palette) {
    let lit = value.map_or(0usize, |v| (v * 24.0).round().clamp(0.0, 24.0) as usize);
    if r.left().fract() != 0.0 || r.top().fract() != 0.0 {
        let step = r.width() / 24.0;
        let mut shapes = Vec::with_capacity(24);
        for i in 0..24 {
            let on = lit > i;
            let left = (r.left() + step * i as f32).round();
            let part = r.with_min_x(left).with_max_x(left + step.floor() - 1.0);
            shapes.push(Shape::rect_filled(part, 1, if on { pal.accent_bright } else { pal.surface0 }));
        }
        p.add(Shape::mesh(tessellated(p.ctx(), Shape::Vec(shapes))));
        return;
    }
    type Key = ([u32; 2], usize, Color32, Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Vec<(Key, Arc<Mesh>)>> = const { RefCell::new(Vec::new()) };
    }
    let size = r.size();
    let key: Key = ([size.x.to_bits(), size.y.to_bits()], lit, pal.accent_bright, pal.surface0, tess_key(p));
    let base = CACHE.with_borrow_mut(|slots| {
        if let Some((_, m)) = slots.iter().find(|(k, _)| *k == key) {
            return Arc::clone(m);
        }
        let local = Rect::from_min_size(Pos2::ZERO, size);
        let step = local.width() / 24.0;
        let mut shapes = Vec::with_capacity(24);
        for i in 0..24 {
            let on = lit > i;
            let left = (step * i as f32).round();
            let part = local.with_min_x(left).with_max_x(left + step.floor() - 1.0);
            shapes.push(Shape::rect_filled(part, 1, if on { pal.accent_bright } else { pal.surface0 }));
        }
        let baked = Arc::new(tessellated(p.ctx(), Shape::Vec(shapes)));
        if slots.len() >= 32 {
            slots.remove(0);
        }
        slots.push((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::mesh(translated_mesh(&base, r.min.to_vec2())));
}

pub(super) fn honeycomb(p: &Painter, l: &Layout, pal: Palette) {
    type Key = ([u32; 4], Color32, Color32, Color32, (u32, bool));
    thread_local! {
        static CACHE: RefCell<Option<(Key, Arc<Mesh>)>> = const { RefCell::new(None) };
    }
    let key = (rect_bits(l.field), pal.surface0, pal.accent_bright, pal.dot_warning, tess_key(p));
    let mesh = CACHE.with_borrow_mut(|slot| {
        if let Some((k, m)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(m);
        }
        let mut shapes = Vec::with_capacity(220);
        shapes.push(Shape::rect_filled(l.field, 0, pal.surface0));
        let mut dots = Mesh::default();
        let tint = pal.accent_bright.lerp_to_gamma(pal.dot_warning, 0.52);
        let r = 34.0_f32;
        let dx = r * 3.0_f32.sqrt();
        let dy = r * 1.5;
        let cols = (l.field.width() / dx).ceil() as i32 + 2;
        let rows = (l.field.height() / dy).ceil() as i32 + 2;
        let stroke = Stroke::new(1.0, tint.gamma_multiply(0.11));
        let dot_color = tint.gamma_multiply(0.22);
        let center = l.field.center();
        let max_dist = (l.field.width().hypot(l.field.height()) * 0.5).max(1.0);
        for row in -1..=rows {
            let y = l.field.top() + row as f32 * dy;
            let row_shift = if row.rem_euclid(2) == 1 { dx * 0.5 } else { 0.0 };
            for col in -1..=cols {
                let c = pos2(l.field.left() + col as f32 * dx + row_shift, y);
                if !l.field.expand(r).contains(c) {
                    continue;
                }
                let verts = [
                    c + vec2(0.0, -r),
                    c + vec2(dx * 0.5, -r * 0.5),
                    c + vec2(dx * 0.5, r * 0.5),
                    c + vec2(0.0, r),
                ];
                let edge_fade = (1.0 - (c.distance(center) / max_dist) * 0.45).clamp(0.35, 1.0);
                let edge_stroke = Stroke::new(stroke.width, tint.gamma_multiply(0.12 * edge_fade));
                shapes.push(Shape::line(verts.to_vec(), edge_stroke));
                dots.add_colored_rect(
                    Rect::from_center_size(verts[0], Vec2::splat(2.5)),
                    dot_color.gamma_multiply(edge_fade),
                );
            }
        }
        shapes.push(Shape::mesh(dots));
        let baked = Arc::new(tessellated(p.ctx(), Shape::Vec(shapes)));
        #[cfg(test)]
        note_art_build();
        *slot = Some((key, Arc::clone(&baked)));
        baked
    });
    p.add(Shape::Mesh(mesh));
}

pub(super) fn cable(p: &Painter, a: Pos2, b: Pos2, gap: f32, tint: Color32, running: bool) {
    let toward = if a.x < p.clip_rect().center().x { 1.0 } else { -1.0 };
    let d = Vec2::X * gap * 0.54 * toward;
    let points = [a, a + d, if a.x == b.x { b + d } else { b - d }, b];
    for (w, alpha) in [(8.0, 0.08), (2.0, 0.84)] {
        let line = egui::epaint::CubicBezierShape::from_points_stroke(
            points,
            false,
            Color32::TRANSPARENT,
            Stroke::new(w, tint.gamma_multiply(alpha)),
        );
        p.add(line);
    }
    let back = if b.x < p.clip_rect().center().x { 1.0 } else { -1.0 };
    for dy in [-5.0, 5.0] {
        p.line_segment([b, b + vec2(back * 9.0, dy)], Stroke::new(2.0, tint));
    }
    if running {
        let at = b + vec2(back * 20.0, 0.0);
        let ahead = vec2(-back, 0.0);
        let honey = Color32::from_rgb(245, 190, 44);
        let ink = Color32::from_rgb(32, 24, 16);
        let wing = Color32::from_rgba_unmultiplied(238, 247, 255, 185);
        p.circle_filled(at, 8.0, tint.gamma_multiply(0.18));
        p.circle_filled(at + vec2(0.0, -3.5), 2.4, wing);
        p.circle_filled(at + vec2(0.0, 3.5), 2.4, wing);
        p.circle_filled(at - ahead * 2.0, 3.0, honey);
        p.line_segment([at - ahead * 2.0 + vec2(0.0, -2.5), at - ahead * 2.0 + vec2(0.0, 2.5)], Stroke::new(1.3, ink));
        p.circle_filled(at + ahead * 2.2, 2.0, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_art_reuses_meshes_and_invalidates_each_key_input() {
        let ctx = egui::Context::default();
        let pal_dark = Palette::for_theme(ThemeKind::HexuDark);
        let pal_light = Palette::for_theme(ThemeKind::Light);
        let rect_a = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 260.0));
        let rect_b = Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 260.0));

        let run = |draw: &dyn Fn(&Painter)| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                draw(ui.painter());
            });
            out.textures_delta.clear();
            out.shapes
        };

        ART_BUILDS.with(|c| c.set(0));
        let s1 = run(&|p| valley(p, rect_a));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 1);
        let s2 = run(&|p| valley(p, rect_a));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 1, "valley cache must hit on identical key");
        assert_eq!(s1.len(), 1);
        assert_eq!(s2.len(), 1);
        let _ = run(&|p| valley(p, rect_b));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), 2, "valley cache must rebuild on rect change");

        let layout = Layout::new(rect_a, GraphMode::Spydr);
        let before = ART_BUILDS.with(std::cell::Cell::get);
        let _ = run(&|p| honeycomb(p, &layout, pal_dark));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 1);
        let _ = run(&|p| honeycomb(p, &layout, pal_dark));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 1, "honeycomb cache must hit");
        let _ = run(&|p| honeycomb(p, &layout, pal_light));
        assert_eq!(ART_BUILDS.with(std::cell::Cell::get), before + 2, "honeycomb cache must rebuild on palette change");

        let meter_r = Rect::from_min_size(pos2(20.0, 40.0), vec2(120.0, 11.0));
        let m1 = run(&|p| meter(p, meter_r, Some(0.5), pal_dark));
        let m2 = run(&|p| meter(p, meter_r, Some(0.75), pal_dark));
        assert_eq!(m1.len(), 1);
        assert_eq!(m2.len(), 1);
        assert_ne!(
            format!("{:?}", m1[0].shape),
            format!("{:?}", m2[0].shape),
            "meter cache must distinguish different fill fractions"
        );
    }
}
