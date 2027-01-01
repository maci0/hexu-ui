//! The monospaced font of code and terminals: JetBrains Mono, which comes with the app, or one that
//! is installed on this computer.

use crossbeam_channel::Receiver;
use egui::epaint::text::{FontData, FontDefinitions, VariationCoords};
use egui::{Context, FontFamily, FontId};
use fastframe_text::TextRendering;
use resvg::usvg::fontdb::{Database, FaceInfo, Source, Style};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Once, OnceLock};

/// The font that comes with the app, in the cut without ligatures.
pub const INCLUDED: &str = "JetBrains Mono";

/// The faces of the font: regular, bold, italic and both.
const FACES: [&str; 4] = ["Mono", "Mono Bold", "Mono Italic", "Mono Bold Italic"];
const CHECK_AFTER: std::time::Duration = std::time::Duration::from_secs(5);
const BOLD: f32 = 700.0;
const REGULAR: f32 = 400.0;

/// The data of each face that the font has.
type Faces = [Option<FontData>; 4];
type Loaded = (Faces, Option<FontDefinitions>, Option<TextRendering>);

/// A face of [`FontFamily::Monospace`], with letters of the same width. Only terminals use them all.
pub fn face(size: f32, bold: bool, italic: bool) -> FontId {
    static FAMILIES: LazyLock<[FontFamily; 4]> = LazyLock::new(|| {
        let [_, others @ ..] = FACES.map(|name| FontFamily::Name(name.into()));
        let [bold, italic, both] = others;
        [FontFamily::Monospace, bold, italic, both]
    });
    FontId::new(size, FAMILIES[usize::from(bold) + 2 * usize::from(italic)].clone())
}

/// Whether the font in use has italic letters. Those of one without are slanted ones.
pub fn has_italic(ctx: &Context) -> bool {
    ctx.fonts(|fonts| fonts.definitions().font_data.contains_key(FACES[2]))
}

/// Leads the monospaced family of `fonts` with the font called `name`, or with the included one if
/// that is not installed. Reads files, so it is not for the UI thread unless `name` is [`INCLUDED`].
pub fn add_to(fonts: &mut FontDefinitions, name: &str) {
    lead(fonts, faces(name));
}

fn bundled_face(index: usize) -> &'static [u8] {
    static FACES_DATA: std::sync::OnceLock<(Box<[u8]>, [(usize, usize); 4])> = std::sync::OnceLock::new();
    let (blob, ranges) = FACES_DATA.get_or_init(|| {
        use std::io::Read as _;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(
            include_bytes!(concat!(env!("OUT_DIR"), "/jetbrains_mono.zlib")).as_slice(),
        )
        .read_to_end(&mut raw)
        .expect("bundled JetBrains Mono NL fonts decode");
        let mut ranges = [(0usize, 0usize); 4];
        let mut pos = 16usize;
        for (i, slot) in ranges.iter_mut().enumerate() {
            let len = u32::from_le_bytes(raw[i * 4..(i + 1) * 4].try_into().unwrap()) as usize;
            *slot = (pos, pos + len);
            pos += len;
        }
        (raw.into_boxed_slice(), ranges)
    });
    let (start, end) = ranges[index];
    &blob[start..end]
}

fn faces(name: &str) -> Faces {
    let included = || [0, 1, 2, 3].map(|index| Some(FontData::from_static(bundled_face(index))));
    if name == INCLUDED {
        return included();
    }
    let read = |face: &Option<(PathBuf, u32)>| {
        let (path, index) = face.as_ref()?;
        let bytes = std::fs::read(path).map_err(|err| log::warn!("could not read {}: {err}", path.display())).ok()?;
        Some(FontData { index: *index, ..FontData::from_owned(bytes) })
    };
    let font = installed().iter().find(|font| font.name == name);
    let faces = font.map(|font| font.faces.each_ref().map(read));
    faces.filter(|faces| faces[0].is_some()).unwrap_or_else(included)
}

fn lead(fonts: &mut FontDefinitions, faces: Faces) {
    // Of an earlier font.
    fonts.font_data.retain(|name, _| !FACES.contains(&name.as_str()));
    fonts.families.retain(|family, _| !matches!(family, FontFamily::Name(name) if FACES.contains(&&**name)));
    let chain = fonts.families.entry(FontFamily::Monospace).or_default();
    chain.retain(|name| !FACES.contains(&name.as_str()));

    let [regular, bold, italic, both] = faces;
    // A variable font has all weights in one file. Others have nothing to vary.
    let weigh = |data: Option<FontData>, weight: f32| {
        data.map(|mut data| {
            data.tweak.coords = VariationCoords::new([(b"wght", weight)]);
            data
        })
    };
    let bold = bold.or_else(|| regular.clone());
    let both = both.or_else(|| italic.clone());
    let faces = [weigh(regular, REGULAR), weigh(bold, BOLD), weigh(italic, REGULAR), weigh(both, BOLD)];
    let has = faces.each_ref().map(Option::is_some);
    for (name, data) in FACES.into_iter().zip(faces) {
        if let Some(data) = data {
            fonts.font_data.insert(name.to_owned(), Arc::new(data));
        }
    }
    let behind = fonts.families[&FontFamily::Monospace].clone();
    for (at, name) in FACES.into_iter().enumerate() {
        // The upright one of the same weight stands in for an italic one.
        let lead = if has[at] { at } else { at % 2 };
        let chain = std::iter::once(FACES[lead].to_owned()).chain(behind.iter().cloned()).collect();
        let family = if at == 0 { FontFamily::Monospace } else { FontFamily::Name(name.into()) };
        fonts.families.insert(family, chain);
    }
}

/// An installed font, with the file and the place in it of each face.
struct Installed {
    name: String,
    faces: [Option<(PathBuf, u32)>; 4],
}

static INSTALLED: OnceLock<Vec<Installed>> = OnceLock::new();

/// Looks through all font files the first time, so it is not for the UI thread.
fn installed() -> &'static [Installed] {
    INSTALLED.get_or_init(|| monospaced(&crate::mermaid::svg_options().fontdb))
}

/// The names of the installed fonts, in order. `None` until they are known: the first call starts to
/// look for them, and asks for a frame then.
pub fn installed_names(ctx: &Context) -> Option<impl Iterator<Item = &'static str> + Clone + use<>> {
    static SEARCH: Once = Once::new();
    if INSTALLED.get().is_none() {
        SEARCH.call_once(|| {
            let ctx = ctx.clone();
            let search = move || {
                installed();
                ctx.request_repaint();
            };
            if let Err(err) = std::thread::Builder::new().name("hexu-ui-mono-fonts".into()).spawn(search) {
                log::warn!("could not look for fonts: {err}");
            }
        });
    }
    INSTALLED.get().map(|fonts| fonts.iter().map(|font| font.name.as_str()))
}

fn monospaced(db: &Database) -> Vec<Installed> {
    let mut found: Vec<(String, Vec<&FaceInfo>)> = Vec::new();
    for face in db.faces().filter(|face| face.monospaced) {
        let Some((name, _)) = face.families.first() else { continue };
        // Pictures instead of letters.
        if name.contains("Emoji") || name == INCLUDED {
            continue;
        }
        match found.iter_mut().find(|(known, _)| known == name) {
            Some((_, faces)) => faces.push(face),
            None => found.push((name.clone(), vec![face])),
        }
    }
    let mut fonts: Vec<Installed> = found
        .into_iter()
        .filter_map(|(name, faces)| {
            let nearest = |weights: std::ops::RangeInclusive<u16>, goal: u16, italic: bool| {
                let fits = |face: &&&FaceInfo| weights.contains(&face.weight.0) && (face.style != Style::Normal) == italic;
                let face = faces.iter().filter(fits).min_by_key(|face| face.weight.0.abs_diff(goal))?;
                match &face.source {
                    #[cfg(not(target_arch = "wasm32"))]
                    Source::File(path) | Source::SharedFile(path, _) => Some((path.clone(), face.index)),
                    Source::Binary(_) => None,
                }
            };
            let faces = [
                nearest(1..=599, 400, false).or_else(|| nearest(600..=1000, 400, false)),
                nearest(600..=1000, 700, false),
                nearest(1..=599, 400, true),
                nearest(600..=1000, 700, true),
            ];
            faces[0].is_some().then_some(Installed { name, faces })
        })
        .collect();
    fonts.sort_by_cached_key(|font| font.name.to_lowercase());
    fonts
}

/// Exchanges the font while the app runs.
pub struct Switch {
    name: String,
    loading: Option<Receiver<Loaded>>,
    is_classic: bool,
    loaded_classic: bool,
    /// How the desktop draws text, if that is new.
    pub rendering: Option<TextRendering>,
    /// How many fonts there were before the one in use.
    pub changes: u64,
}

impl Switch {
    /// For a window that started with the font called `name`.
    pub fn new(name: &str, is_classic: bool) -> Self {
        Self { name: name.to_owned(), loading: None, changes: 0, rendering: None, is_classic, loaded_classic: is_classic }
    }

    /// Called in each frame. Reads the font called `name` once that is another one than before, and
    /// returns whether the next frame is the first with it.
    pub fn follow(&mut self, ctx: &Context, name: &str, rendering: &TextRendering, is_classic: bool) -> bool {
        if self.name != name || self.is_classic != is_classic {
            self.is_classic = is_classic;
            self.read(ctx, name);
        }
        self.loading.is_some() && self.poll(ctx, rendering)
    }

    /// Whether the render loop needs a full pass to install a loaded font.
    pub fn has_ready_update(&self) -> bool {
        self.loading.as_ref().is_some_and(|receiver| !receiver.is_empty())
    }

    /// Looks, after the start, whether other fonts or another way to draw text are in use than the
    /// `kept` ones that the window started with. The next [`Self::follow`] applies them then.
    pub fn check(&mut self, ctx: &Context, kept: crate::font_cache::Kept) {
        if self.is_classic || self.loading.is_some() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (name, ctx) = (self.name.clone(), ctx.clone());
        let check = move || {
            // It reads many files, which the rest of the start also does.
            std::thread::sleep(CHECK_AFTER);
            crate::perf::lower_worker_thread_priority();
            if let Some((fonts, rendering)) = kept.check() {
                let _ = tx.send((faces(&name), Some(fonts), Some(rendering)));
                ctx.request_repaint();
            }
        };
        match std::thread::Builder::new().name("hexu-ui-check-fonts".into()).spawn(check) {
            Ok(_) => self.loading = Some(rx),
            Err(err) => log::warn!("could not check the fonts: {err}"),
        }
    }

    fn read(&mut self, ctx: &Context, name: &str) {
        self.loading = None;
        name.clone_into(&mut self.name);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (name, ctx) = (name.to_owned(), ctx.clone());
        let is_classic = self.is_classic;
        let reset = self.loaded_classic != is_classic;
        let read = move || {
            let fonts = reset.then(|| crate::theme::fonts_of(is_classic));
            let _ = tx.send((faces(&name), fonts, None));
            ctx.request_repaint();
        };
        match std::thread::Builder::new().name("hexu-ui-mono-font".into()).spawn(read) {
            Ok(_) => self.loading = Some(rx),
            Err(err) => log::warn!("could not read a font: {err}"),
        }
    }

    fn poll(&mut self, ctx: &Context, rendering: &TextRendering) -> bool {
        let Some(rx) = self.loading.as_ref() else { return false };
        let (faces, fonts, new_rendering) = match rx.try_recv() {
            Ok(loaded) => loaded,
            Err(crossbeam_channel::TryRecvError::Empty) => return false,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.loading = None;
                return false;
            }
        };
        self.loading = None;
        let reset = fonts.is_some();
        let mut fonts = fonts.unwrap_or_else(|| ctx.fonts(|fonts| fonts.definitions().clone()));
        lead(&mut fonts, faces);
        self.rendering = new_rendering;
        let rendering = new_rendering.as_ref().unwrap_or(rendering);
        let rendering = if self.is_classic { crate::win2k::text_rendering(rendering) } else { *rendering };
        if reset {
            rendering.apply_to(&mut fonts);
        } else {
            for name in FACES {
                if let Some(data) = fonts.font_data.get_mut(name) {
                    rendering.tweak(&mut Arc::make_mut(data).tweak);
                }
            }
        }
        self.loaded_classic = self.is_classic;
        ctx.set_fonts(fonts);
        self.changes += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets;
    use egui::{Color32, Galley};

    fn widths(ctx: &Context) -> [f32; 4] {
        [(false, false), (true, false), (false, true), (true, true)]
            .map(|(bold, italic)| ctx.fonts_mut(|fonts| fonts.glyph_width(&face(13.0, bold, italic), 'm')))
    }

    fn pass(ctx: &Context) {
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
    }

    #[test]
    fn all_faces_have_letters_of_one_width() {
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        add_to(&mut fonts, INCLUDED);
        ctx.set_fonts(fonts);
        pass(&ctx);
        assert!(has_italic(&ctx));
        let [regular, others @ ..] = widths(&ctx);
        assert_eq!(others, [regular; 3]);
    }

    #[test]
    fn a_font_that_is_gone_leaves_the_included_one() {
        let [mut fonts, mut included] = [FontDefinitions::default(), FontDefinitions::default()];
        add_to(&mut fonts, "No such font");
        add_to(&mut included, INCLUDED);
        assert!(fonts == included);
    }

    #[test]
    fn text_from_before_a_change_is_laid_out_again() {
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        add_to(&mut fonts, INCLUDED);
        ctx.set_fonts(fonts);
        let mut switch = Switch::new(INCLUDED, false);
        for pass in 0..4 {
            if pass == 2 {
                let (tx, rx) = crossbeam_channel::bounded(1);
                let bold = FontData::from_static(bundled_face(1));
                tx.send(([Some(bold), None, None, None], None, None)).unwrap();
                switch.loading = Some(rx);
            }
            let mut out = ctx.run_ui(Default::default(), |ui| {
                assert_eq!(switch.follow(ui.ctx(), INCLUDED, &TextRendering::default(), false), pass == 2);
                widgets::begin_frame(ui.ctx());
                // The atlas has these in another order after the change.
                let texts = if pass < 2 { ["code", "Settings"] } else { ["Settings", "code"] };
                for text in texts {
                    let font = if text == "code" { face(13.0, false, false) } else { FontId::proportional(13.0) };
                    let kept = widgets::cached_no_wrap_galley(ui.painter(), text, font.clone(), Color32::WHITE);
                    let new = ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE);
                    let places = |galley: &Galley| -> Vec<_> {
                        galley.rows[0].visuals.mesh.vertices.iter().map(|vertex| vertex.uv).collect()
                    };
                    assert_eq!(places(&kept), places(&new), "{text} in pass {pass}");
                }
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn composer_rebuilds_glyphs_after_macos9_to_light_or_dark() {
        use crate::protocol::{AgentModelDefinition, ProviderSnapshotEntry, ThinkingOption};
        use crate::theme::ThemeKind;

        const DRAFT: &str = "Draft text with glyphs";
        const MODEL: &str = "Example model";
        const THINKING: &str = "Extra high";

        for target in [ThemeKind::Light, ThemeKind::HexuDark] {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
            state.config.animate_interface = false;
            state.config.mono_font = INCLUDED.to_owned();
            state.composer_text = DRAFT.to_owned();
            let agent = state.agents.get_mut("agent-0").unwrap();
            agent.snapshot.model = Some("model".into());
            agent.snapshot.thinking_option_id = Some("high".into());
            state.providers.push(ProviderSnapshotEntry {
                provider: "claude".into(),
                models: Some(vec![AgentModelDefinition {
                    id: "model".into(),
                    label: MODEL.into(),
                    thinking_options: Some(vec![ThinkingOption { id: "high".into(), label: THINKING.into() }]),
                    ..Default::default()
                }]),
                ..Default::default()
            });

            let rendering = TextRendering { hinting: fastframe_text::Hinting::None, ..TextRendering::default() };
            state.text_rendering = rendering;
            let standard_fonts = fastframe_fonts::FontSetup::default()
                .primary(fastframe_fonts::Primary::Inter)
                .system_fallbacks(false)
                .definitions();
            let mut classic_fonts = standard_fonts.clone();
            add_to(&mut classic_fonts, INCLUDED);
            crate::win2k::text_rendering(&rendering).apply_to(&mut classic_fonts);
            ctx.set_fonts(classic_fonts);
            state.mono_font = Switch::new(INCLUDED, true);
            state.set_theme(&ctx, ThemeKind::MacOs9);

            let draw = |state: &mut crate::state::AppState, prefill_size| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0))),
                    ..Default::default()
                };
                let mut fill = 0.0;
                let mut out = ctx.run_ui(input, |ui| {
                    if let Some(size) = prefill_size {
                        // A layout before polling makes egui defer set_fonts until the next pass.
                        let _ = ui.painter().layout_no_wrap("WXYZ".into(), FontId::proportional(size), Color32::WHITE);
                    }
                    fill = ctx.fonts(|fonts| fonts.font_atlas_fill_ratio());
                    crate::ui::render_app(ui, state);
                });
                out.textures_delta.clear();
                (out.shapes, fill)
            };
            draw(&mut state, None);
            assert!(state.palette.macos9);

            // Control when the background load finishes so the test needs no sleeps or system fonts.
            let (tx, rx) = crossbeam_channel::bounded(1);
            state.mono_font.is_classic = false;
            state.mono_font.loading = Some(rx);
            state.set_theme(&ctx, target);
            state.apply_next_look(&ctx);
            draw(&mut state, None);
            draw(&mut state, None);
            assert_eq!(state.palette, crate::theme::Palette::for_theme(target));
            tx.send((faces(INCLUDED), Some(standard_fonts), None)).unwrap();

            let old_atlas = ctx.fonts(|fonts| fonts.definitions().clone());
            let (_, before_fill) = draw(&mut state, Some(12.0));
            assert!(ctx.fonts(|fonts| fonts.definitions() == &old_atlas), "the swap was deferred");
            let (shapes, after_fill) = draw(&mut state, Some(96.0));
            assert!(ctx.fonts(|fonts| fonts.definitions() != &old_atlas), "the new fonts are active");
            assert!(after_fill >= before_fill, "the fill level must not expose the replacement");

            for label in [DRAFT, MODEL, THINKING] {
                let painted = shapes.iter().find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(&text.galley),
                    _ => None,
                }).unwrap_or_else(|| panic!("missing composer text {label:?} after switching to {target:?}"));
                let fresh = ctx.fonts_mut(|fonts| fonts.layout_job((*painted.job).clone()));
                assert!(!fresh.is_empty(), "{target:?}: {label}");
                for (painted_row, fresh_row) in painted.rows.iter().zip(&fresh.rows) {
                    assert_eq!(painted_row.visuals.mesh, fresh_row.visuals.mesh, "{target:?}: {label}");
                }
                assert_eq!(painted.rows.len(), fresh.rows.len(), "{target:?}: {label}");
            }
        }
    }

    /// Texts share what `vendor/epaint` keeps for a face and a script.
    #[test]
    fn a_text_is_laid_out_the_same_after_others_as_alone() {
        let context = || {
            let ctx = Context::default();
            let mut fonts = FontDefinitions::default();
            add_to(&mut fonts, INCLUDED);
            ctx.set_fonts(fonts);
            pass(&ctx);
            ctx
        };
        let shared = context();
        let fonts = [FontId::proportional(13.0), face(13.0, false, false), face(13.0, true, true)];
        for text in ["office AVATAR", "Отправить", "Γειά σου", "e\u{301}te 1/2", "office AVATAR", "שלום", "To -> it"] {
            for font in &fonts {
                let [after, alone] = [&shared, &context()].map(|ctx| {
                    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE));
                    galley.rows[0].glyphs.iter().map(|glyph| (glyph.pos, glyph.advance_width)).collect::<Vec<_>>()
                });
                assert_eq!(after, alone, "{text} in {font:?}");
            }
        }
    }

    #[test]
    fn a_font_without_other_faces_replaces_all_of_the_one_before() {
        let ctx = Context::default();
        let mut fonts = FontDefinitions::default();
        let before = fonts.families[&FontFamily::Monospace].clone();
        add_to(&mut fonts, INCLUDED);
        ctx.set_fonts(fonts);
        pass(&ctx);

        let mut switch = Switch::new(INCLUDED, false);
        let (tx, rx) = crossbeam_channel::bounded(1);
        switch.loading = Some(rx);
        assert!(!switch.follow(&ctx, INCLUDED, &TextRendering::default(), false), "it is still being read");
        let regular = FontData::from_static(bundled_face(0));
        tx.send(([Some(regular), None, None, None], None, None)).unwrap();
        assert!(switch.follow(&ctx, INCLUDED, &TextRendering::default(), false));
        assert!(!switch.follow(&ctx, INCLUDED, &TextRendering::default(), false), "only once");
        pass(&ctx);

        assert!(!has_italic(&ctx));
        let [regular, others @ ..] = widths(&ctx);
        assert_eq!(others, [regular; 3]);
        let fonts = ctx.fonts(|fonts| fonts.definitions().clone());
        assert_eq!(fonts.families[&FontFamily::Monospace][1..], before);
        assert_eq!(fonts.families[&face(13.0, false, true).family][0], FACES[0]);
        assert!(fonts.font_data[FACES[0]].tweak.hinting.is_some(), "drawn like the rest");
    }
}
