use crate::arena::Theme;
use crate::arena::fight::Banner;
use egui::{Color32, ColorImage, Context, Pos2, Rect, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use std::sync::{Arc, OnceLock};

/// Frames of one size with a common anchor, and below them the same frames as white silhouettes.
pub struct Sheet {
    pub texture: TextureHandle,
    pub cell: Vec2,
    pub anchor: Vec2,
    cols: usize,
    size: Vec2,
}

impl Sheet {
    fn load(ctx: &Context, File { bytes, cell, anchor }: File) -> Self {
        let image = image::load_from_memory(bytes).expect("embedded arena artwork").into_rgba8();
        let (w, h) = (image.width() as usize, image.height() as usize);
        let mut pixels = ColorImage::from_rgba_unmultiplied([w, h], &image).pixels().to_vec();
        let solid = |pixel: &Color32| if pixel.a() > 0 { Color32::WHITE } else { Color32::TRANSPARENT };
        pixels.extend(pixels.iter().map(solid).collect::<Vec<_>>());
        let size = vec2(w as f32, h as f32);
        let cell = if cell == Vec2::ZERO { size } else { cell };
        Self {
            texture: ctx.load_texture("arena-sheet", ColorImage::new([w, 2 * h], pixels), TextureOptions::NEAREST),
            cell,
            anchor,
            cols: (size.x / cell.x) as usize,
            size,
        }
    }

    /// Where a frame is in the sheet.
    pub fn part(&self, frame: usize) -> Rect {
        let at = vec2((frame % self.cols) as f32, (frame / self.cols) as f32) * self.cell;
        Rect::from_min_size(at.to_pos2(), self.cell)
    }

    pub fn uv(&self, frame: usize, flip: bool, solid: bool) -> Rect {
        let mut uv = self.part_uv(self.part(frame));
        if solid {
            uv = uv.translate(vec2(0.0, 0.5));
        }
        if flip {
            std::mem::swap(&mut uv.min.x, &mut uv.max.x);
        }
        uv
    }

    pub fn part_uv(&self, part: Rect) -> Rect {
        let at = |p: Pos2| pos2(p.x / self.size.x, p.y / (2.0 * self.size.y));
        Rect::from_min_max(at(part.min), at(part.max))
    }
}

#[derive(Clone, Copy)]
struct File {
    bytes: &'static [u8],
    /// Zero for a sheet that is one frame.
    cell: Vec2,
    anchor: Vec2,
}

/// The artwork of one theme.
struct Files {
    set: Set,
    stage: File,
    fighters: [File; 2],
    beasts: File,
    throne: File,
    judge: File,
    busts: File,
    faces: File,
    letters: File,
    letter_widths: [f32; 6],
}

macro_rules! file {
    ($name:expr) => {
        file!($name, (0.0, 0.0), (0.0, 0.0))
    };
    ($name:expr, $cell:expr, $anchor:expr) => {
        File {
            bytes: include_bytes!(concat!("../../../assets/arena/", $name, ".webp")),
            cell: vec2($cell.0, $cell.1),
            anchor: vec2($anchor.0, $anchor.1),
        }
    };
}

/// The files in the folder of a theme. A fighter and the beasts have a cell size and an anchor.
macro_rules! files {
    ($folder:literal, $a:expr, $b:expr, $beasts:expr, $letter_widths:expr, $set:expr) => {
        Files {
            set: $set,
            stage: file!(concat!($folder, "/stage")),
            fighters: [
                file!(concat!($folder, "/fighter-a"), $a.0, $a.1),
                file!(concat!($folder, "/fighter-b"), $b.0, $b.1),
            ],
            beasts: file!(concat!($folder, "/beasts"), $beasts.0, $beasts.1),
            throne: file!(concat!($folder, "/throne"), (41.0, 46.0), (20.0, 45.0)),
            judge: file!(concat!($folder, "/judge"), (164.0, 184.0), (82.0, 184.0)),
            busts: file!(concat!($folder, "/busts"), (128.0, 128.0), (0.0, 0.0)),
            faces: file!(concat!($folder, "/faces"), (34.0, 34.0), (0.0, 0.0)),
            letters: file!(concat!($folder, "/letters")),
            letter_widths: $letter_widths,
        }
    };
}

/// What a theme says, and where things are in its stage picture, in pixels.
pub struct Set {
    /// The lettering when the loser lands in the pit.
    pub cry: &'static str,
    /// What the loser is then.
    pub prey: &'static str,
    /// The beasts swim, and the last frame of their sheet is a splash.
    pub wet: bool,
    /// The line the fighters stand on.
    pub ground: f32,
    /// The bottom of the pit, where the beasts are.
    pub pit: f32,
    /// How far the beasts get from the middle.
    pub roam: f32,
    /// The feet of the judge.
    pub throne: Pos2,
    /// How far its eyes are above them.
    pub eyes: f32,
    /// Its eyes in the picture close up.
    pub gaze: Pos2,
    /// The discs on the two banners and their radius.
    pub discs: [Pos2; 2],
    pub disc: f32,
    /// Parts in front of the pit, which hide what is in it.
    pub rims: &'static [Rect],
    pub crowd: &'static [Rect],
    pub flames: &'static [Rect],
    /// Lamps that only glow, and the light they add.
    pub lamps: &'static [(Pos2, Color32)],
}

const fn part(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { min: pos2(x, y), max: pos2(x + w, y + h) }
}

static GLADIATORS: Files = files!(
    "gladiators",
    ((96.0, 74.0), (43.0, 73.0)),
    ((102.0, 74.0), (45.0, 73.0)),
    ((73.0, 60.0), (36.0, 59.0)),
    [116.0, 219.0, 294.0, 356.0, 248.0, 227.0],
    Set {
        cry: "TO THE LIONS!",
        prey: "Lion food",
        wet: false,
        ground: 134.0,
        pit: 208.0,
        roam: 34.0,
        throne: pos2(320.0, 86.0),
        eyes: 34.0,
        gaze: pos2(84.0, 32.0),
        discs: [pos2(163.0, 80.0), pos2(477.0, 80.0)],
        disc: 13.0,
        rims: &[part(192.0, 210.0, 256.0, 14.0)],
        crowd: &[part(0.0, 34.0, 234.0, 27.0), part(406.0, 34.0, 234.0, 27.0)],
        flames: &[
            part(33.0, 65.0, 15.0, 16.0),
            part(118.0, 65.0, 15.0, 16.0),
            part(205.0, 65.0, 15.0, 16.0),
            part(421.0, 65.0, 15.0, 16.0),
            part(508.0, 65.0, 15.0, 16.0),
            part(593.0, 65.0, 15.0, 16.0),
        ],
        lamps: &[],
    }
);

static PIRATES: Files = files!(
    "pirates",
    ((95.0, 74.0), (41.0, 73.0)),
    ((96.0, 74.0), (40.0, 73.0)),
    ((90.0, 98.0), (45.0, 91.0)),
    [115.0, 204.0, 285.0, 378.0, 260.0, 240.0],
    Set {
        cry: "TO THE SHARKS!",
        prey: "Shark bait",
        wet: true,
        ground: 138.0,
        pit: 208.0,
        roam: 30.0,
        throne: pos2(320.0, 86.0),
        eyes: 32.0,
        gaze: pos2(84.0, 47.0),
        discs: [pos2(223.5, 67.0), pos2(416.5, 67.0)],
        disc: 18.0,
        rims: &[part(206.0, 206.0, 94.0, 18.0), part(341.0, 206.0, 90.0, 18.0)],
        crowd: &[
            part(12.0, 22.0, 32.0, 24.0),
            part(52.0, 28.0, 40.0, 22.0),
            part(550.0, 28.0, 42.0, 22.0),
            part(592.0, 20.0, 40.0, 24.0),
        ],
        flames: &[],
        lamps: &[
            (pos2(20.0, 9.0), LAMP),
            (pos2(260.0, 60.0), LAMP),
            (pos2(380.0, 60.0), LAMP),
            (pos2(620.0, 9.0), LAMP),
        ],
    }
);

static ATLANTIS: Files = Files {
    stage: file!("atlantis/stage"),
    fighters: [
        file!("atlantis/fighter-a", (136.0, 76.0), (78.0, 74.0)),
        file!("atlantis/fighter-b", (136.0, 76.0), (78.0, 74.0)),
    ],
    judge: file!("atlantis/judge", (164.0, 184.0), (82.0, 184.0)),
    throne: file!("atlantis/throne", (41.0, 46.0), (20.0, 45.0)),
    busts: file!("atlantis/busts", (128.0, 128.0), (0.0, 0.0)),
    faces: file!("atlantis/faces", (34.0, 34.0), (0.0, 0.0)),
    beasts: file!("atlantis/beasts", (90.0, 98.0), (45.0, 91.0)),
    letters: PIRATES.letters,
    letter_widths: PIRATES.letter_widths,
    set: Set {
        cry: "INTO THE ABYSS!",
        prey: "Leviathan bait",
        wet: true,
        ground: 144.0,
        pit: 214.0,
        roam: 38.0,
        throne: pos2(320.0, 97.0),
        eyes: 20.0,
        gaze: pos2(82.0, 80.0),
        discs: [pos2(225.0, 66.0), pos2(415.0, 66.0)],
        disc: 17.0,
        rims: &[],
        crowd: &[part(156.0, 27.0, 72.0, 30.0), part(426.0, 32.0, 114.0, 24.0)],
        flames: &[],
        lamps: &[(pos2(267.0, 74.0), NEON), (pos2(373.0, 74.0), NEON)],
    },
};

static SAMURAI: Files = files!(
    "samurai",
    ((95.0, 77.0), (41.0, 76.0)),
    ((111.0, 77.0), (47.0, 76.0)),
    ((90.0, 98.0), (45.0, 91.0)),
    [102.0, 208.0, 288.0, 390.0, 249.0, 230.0],
    Set {
        cry: "TO THE DRAGONS!",
        prey: "Dragon snack",
        wet: true,
        ground: 136.0,
        pit: 209.0,
        roam: 16.0,
        throne: pos2(320.0, 82.0),
        eyes: 32.0,
        gaze: pos2(84.0, 44.0),
        discs: [pos2(182.0, 54.0), pos2(458.0, 54.0)],
        disc: 15.0,
        rims: &[
            part(246.0, 213.0, 148.0, 11.0),
            part(246.0, 196.0, 24.0, 17.0),
            part(370.0, 196.0, 24.0, 17.0),
        ],
        crowd: &[part(0.0, 33.0, 104.0, 15.0), part(538.0, 33.0, 102.0, 15.0)],
        flames: &[],
        lamps: &[
            (pos2(7.0, 26.0), LAMP),
            (pos2(27.0, 28.0), LAMP),
            (pos2(46.0, 29.0), LAMP),
            (pos2(64.0, 32.0), LAMP),
            (pos2(80.0, 33.0), LAMP),
            (pos2(94.0, 34.0), LAMP),
            (pos2(545.0, 34.0), LAMP),
            (pos2(559.0, 33.0), LAMP),
            (pos2(575.0, 32.0), LAMP),
            (pos2(593.0, 29.0), LAMP),
            (pos2(612.0, 28.0), LAMP),
            (pos2(631.0, 26.0), LAMP),
            (pos2(260.0, 50.0), LAMP),
            (pos2(380.0, 50.0), LAMP),
            // The stone lanterns. Those above are out of a low picture.
            (pos2(225.0, 72.0), LAMP),
            (pos2(415.0, 72.0), LAMP),
        ],
    }
);

static SPACE: Files = files!(
    "space",
    ((107.0, 76.0), (41.0, 75.0)),
    ((110.0, 76.0), (45.0, 75.0)),
    ((90.0, 98.0), (45.0, 91.0)),
    [113.0, 217.0, 296.0, 368.0, 242.0, 227.0],
    Set {
        cry: "TO THE ALIENS!",
        prey: "Alien lunch",
        wet: true,
        ground: 136.0,
        pit: 209.0,
        roam: 22.0,
        throne: pos2(320.0, 82.0),
        eyes: 31.0,
        gaze: pos2(85.0, 41.0),
        discs: [pos2(179.0, 62.0), pos2(461.0, 62.0)],
        disc: 17.0,
        rims: &[
            part(236.0, 213.0, 168.0, 11.0),
            part(236.0, 200.0, 24.0, 13.0),
            part(380.0, 200.0, 24.0, 13.0),
        ],
        crowd: &[part(0.0, 24.0, 238.0, 16.0), part(402.0, 24.0, 238.0, 16.0)],
        flames: &[],
        lamps: &[
            (pos2(43.0, 66.0), LAMP),
            (pos2(144.0, 66.0), LAMP),
            (pos2(220.0, 66.0), LAMP),
            (pos2(421.0, 66.0), LAMP),
            (pos2(496.0, 66.0), LAMP),
            (pos2(597.0, 66.0), LAMP),
            (pos2(253.0, 50.0), NEON),
            (pos2(387.0, 50.0), NEON),
            (pos2(262.0, 164.0), LAMP),
            (pos2(378.0, 164.0), LAMP),
            (pos2(248.0, 207.0), LAMP),
            (pos2(391.0, 207.0), LAMP),
        ],
    }
);

static WESTERN: Files = files!(
    "western",
    ((108.0, 74.0), (44.0, 73.0)),
    ((113.0, 74.0), (49.0, 73.0)),
    ((90.0, 98.0), (45.0, 91.0)),
    [105.0, 213.0, 305.0, 337.0, 242.0, 224.0],
    Set {
        cry: "TO THE CROCS!",
        prey: "Croc dinner",
        wet: true,
        ground: 136.0,
        pit: 210.0,
        roam: 32.0,
        throne: pos2(320.0, 86.0),
        eyes: 32.0,
        gaze: pos2(86.0, 42.0),
        discs: [pos2(172.0, 58.0), pos2(466.0, 58.0)],
        disc: 13.0,
        rims: &[
            part(224.0, 214.0, 192.0, 10.0),
            part(224.0, 200.0, 24.0, 14.0),
            part(391.0, 200.0, 24.0, 14.0),
        ],
        crowd: &[part(5.0, 36.0, 109.0, 19.0), part(529.0, 36.0, 106.0, 19.0)],
        flames: &[],
        lamps: &[
            (pos2(20.0, 80.0), LAMP),
            (pos2(100.0, 80.0), LAMP),
            (pos2(234.0, 68.0), LAMP),
            (pos2(403.0, 68.0), LAMP),
            (pos2(541.0, 80.0), LAMP),
            (pos2(619.0, 80.0), LAMP),
        ],
    }
);

const LAMP: Color32 = Color32::from_rgb(80, 50, 12);
const NEON: Color32 = Color32::from_rgb(10, 80, 84);
const FX: File = file!("fx", (80.0, 80.0), (40.0, 40.0));

fn files(theme: Theme) -> &'static Files {
    match theme {
        Theme::Gladiators => &GLADIATORS,
        Theme::Pirates => &PIRATES,
        Theme::Atlantis => &ATLANTIS,
        Theme::Samurai => &SAMURAI,
        Theme::Space => &SPACE,
        Theme::Western => &WESTERN,
    }
}

pub fn set(theme: Theme) -> &'static Set {
    &files(theme).set
}

pub const STAGE: Vec2 = vec2(640.0, 224.0);
const LETTER_ROW: f32 = 52.0;

pub struct Art {
    pub theme: Theme,
    pub set: &'static Set,
    pub stage: Sheet,
    pub fighters: [Sheet; 2],
    pub beasts: Sheet,
    /// The judge on the balcony and close up. One frame a [`crate::arena::fight::Thumb`].
    pub throne: Sheet,
    pub judge: Sheet,
    /// Head and shoulders, one frame a side, and the same small for the windows.
    pub busts: Sheet,
    pub faces: Sheet,
    pub letters: Sheet,
    letter_widths: [f32; 6],
    pub fx: Sheet,
    pub font: TextureHandle,
}

impl Art {
    /// The lettering of a banner. A round without a winner has none.
    pub fn lettering(&self, banner: Banner) -> Option<Rect> {
        let row = match banner {
            Banner::Versus => 0,
            Banner::Fight => 1,
            Banner::Finish => 2,
            Banner::Pit if self.theme == Theme::Atlantis => return None,
            Banner::Pit => 3,
            Banner::Victory => 4,
            Banner::Spared => 5,
            Banner::NoContest => return None,
        };
        let at = pos2(0.0, row as f32 * LETTER_ROW);
        Some(Rect::from_min_size(at, vec2(self.letter_widths[row], LETTER_ROW)))
    }
}

pub fn load(ctx: &Context, theme: Theme) -> Arc<OnceLock<Art>> {
    let cache = Arc::new(OnceLock::new());
    let result = cache.clone();
    let ctx = ctx.clone();
    let files = files(theme);
    let decode = move || {
        let sheet = |file: File| Sheet::load(&ctx, file);
        let art = Art {
            theme,
            set: &files.set,
            stage: sheet(files.stage),
            fighters: files.fighters.map(sheet),
            beasts: sheet(files.beasts),
            throne: sheet(files.throne),
            judge: sheet(files.judge),
            letters: sheet(files.letters),
            letter_widths: files.letter_widths,
            busts: sheet(files.busts),
            faces: sheet(files.faces),
            fx: sheet(FX),
            font: ctx.load_texture("arena-font", super::canvas::font_image(), TextureOptions::NEAREST),
        };
        let _ = result.set(art);
        ctx.request_repaint();
    };
    // Headless tests look at one frame and do not wait for a second one.
    if cfg!(test) {
        decode();
    } else {
        std::thread::spawn(decode);
    }
    cache
}
