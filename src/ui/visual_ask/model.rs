use egui::Color32;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const PLUGIN_ID: &str = "visual-ask";

/// Supported Visual Ask widget kinds. Unknown variants from newer daemons deserialize to `Unknown`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualAskKind {
    #[default]
    Annotator,
    Nudger,
    Tradeoff,
    AbPicker,
    Sketchpad,
    PriorityBoard,
    MotionCurve,
    #[serde(other)]
    Unknown,
}

impl VisualAskKind {
    pub const ALL: [Self; 7] = [
        Self::Annotator,
        Self::Nudger,
        Self::Tradeoff,
        Self::AbPicker,
        Self::Sketchpad,
        Self::PriorityBoard,
        Self::MotionCurve,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Annotator => "annotator",
            Self::Nudger => "nudger",
            Self::Tradeoff => "tradeoff",
            Self::AbPicker => "ab_picker",
            Self::Sketchpad => "sketchpad",
            Self::PriorityBoard => "priority_board",
            Self::MotionCurve => "motion_curve",
            Self::Unknown => "unknown",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Annotator => "Circle & Point",
            Self::Nudger => "Layout Nudger",
            Self::Tradeoff => "2D Tradeoff Pad",
            Self::AbPicker => "Swipe Diff & A/B",
            Self::Sketchpad => "Flow Sketchpad",
            Self::PriorityBoard => "Priority Board",
            Self::MotionCurve => "Motion Curve",
            Self::Unknown => "Unknown Widget",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Annotator => "Annotate",
            Self::Nudger => "Nudger",
            Self::Tradeoff => "Tradeoff",
            Self::AbPicker => "A/B Diff",
            Self::Sketchpad => "Sketchpad",
            Self::PriorityBoard => "Priority",
            Self::MotionCurve => "Motion",
            Self::Unknown => "Unknown",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Annotator => "Draw circles, arrows, boxes, and numbered callout pins over screenshots",
            Self::Nudger => "Drag edges directly in the live preview or tweak synced layout tokens",
            Self::Tradeoff => "Nudge the crosshair puck across two competing priorities",
            Self::AbPicker => "Swipe between Before/After, compare side by side, or hand off to Annotate",
            Self::Sketchpad => "Drag nodes, wire arrows, attach sticky notes, and cross out skipped steps",
            Self::PriorityBoard => "Drag or keyboard-sort work across Now, Next, and Skip columns",
            Self::MotionCurve => "Sculpt cubic-bezier handles and feel the easing live",
            Self::Unknown => "Unsupported widget type from a newer plugin version",
        }
    }
}

/// Incoming Visual Ask prompt streamed from the `visual-ask` plugin.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VisualAskRequest {
    pub request_id: String,
    pub kind: VisualAskKind,
    pub title: String,
    pub prompt: String,
    pub params: Value,
    pub agent_id: Option<String>,
    pub created_at: String,
}

/// Events streamed over the `visual_ask.watch` plugin subscription.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VisualAskWatchEvent {
    Snapshot {
        #[serde(default)]
        pending: Vec<VisualAskRequest>,
    },
    Prompt {
        request: VisualAskRequest,
    },
    Resolved {
        #[serde(default, rename = "requestId")]
        request_id: String,
        #[serde(default)]
        #[allow(dead_code)]
        status: String,
    },
    #[serde(other)]
    Unknown,
}

/// Outcome returned by a single widget frame.
#[derive(Clone, Debug)]
pub enum WidgetAction {
    None,
    Changed,
    Submit(Value),
    Cancel,
}

/// Normalized `[0.0..=1.0]` point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NormPoint {
    pub x: f32,
    pub y: f32,
}

impl NormPoint {
    pub fn clamped(x: f32, y: f32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
        }
    }
}

/// Curated annotation ink colors (user-selectable drawing ink swatches).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InkSwatch {
    pub name: &'static str,
    pub hex: &'static str,
    pub color: Color32,
}

pub const INK_SWATCHES: [InkSwatch; 5] = [
    InkSwatch { name: "Coral", hex: "#FF4D4F", color: Color32::from_rgb(0xFF, 0x4D, 0x4F) },
    InkSwatch { name: "Amber", hex: "#FAAD14", color: Color32::from_rgb(0xFA, 0xAD, 0x14) },
    InkSwatch { name: "Emerald", hex: "#22C55E", color: Color32::from_rgb(0x22, 0xC5, 0x5E) },
    InkSwatch { name: "Sky", hex: "#38BDF8", color: Color32::from_rgb(0x38, 0xBD, 0xF8) },
    InkSwatch { name: "Violet", hex: "#A855F7", color: Color32::from_rgb(0xA8, 0x55, 0xF7) },
];

pub fn ink_color_from_hex(hex: &str) -> Color32 {
    if let Some(swatch) = INK_SWATCHES.iter().find(|s| s.hex.eq_ignore_ascii_case(hex)) {
        return swatch.color;
    }
    parse_hex_color(hex).unwrap_or(INK_SWATCHES[0].color)
}

pub fn parse_hex_color(hex: &str) -> Option<Color32> {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
    let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
    let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

// ---------------------------------------------------------------------------
// Widget #1: Screenshot & UI Annotator ("Circle & Point")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotatorTool {
    #[default]
    Freehand,
    Arrow,
    Box,
    Pin,
    #[serde(other)]
    Unknown,
}

impl AnnotatorTool {
    pub const ALL: [Self; 4] = [Self::Freehand, Self::Arrow, Self::Box, Self::Pin];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Freehand => "Circle / Draw",
            Self::Arrow => "Arrow",
            Self::Box => "Box",
            Self::Pin => "Pin",
            Self::Unknown => "Draw",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StrokeAnnotation {
    pub color: String,
    pub points: Vec<NormPoint>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ArrowAnnotation {
    pub color: String,
    pub start: NormPoint,
    pub end: NormPoint,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BoxAnnotation {
    pub color: String,
    pub min: NormPoint,
    pub max: NormPoint,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PinAnnotation {
    pub number: usize,
    pub color: String,
    pub position: NormPoint,
    pub note: String,
}

#[derive(Clone, Debug)]
pub enum AnnotationEntry {
    Stroke(StrokeAnnotation),
    Arrow(ArrowAnnotation),
    Box(BoxAnnotation),
    Pin(PinAnnotation),
}

#[derive(Clone, Default)]
pub enum AsyncImageSlot {
    #[default]
    None,
    Loading(Arc<Mutex<Option<Result<egui::ColorImage, String>>>>),
    Ready(egui::TextureHandle, [usize; 2]),
    Failed(String),
}

impl std::fmt::Debug for AsyncImageSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => write!(f, "None"),
            Self::Loading(_) => write!(f, "Loading"),
            Self::Ready(_, size) => write!(f, "Ready({size:?})"),
            Self::Failed(err) => write!(f, "Failed({err:?})"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnnotatorState {
    pub tool: AnnotatorTool,
    pub ink_index: usize,
    pub image_path: Option<String>,
    pub image_base64: Option<String>,
    pub render_annotated_png: bool,
    pub caption: String,
    pub entries: Vec<AnnotationEntry>,
    pub active_stroke: Option<StrokeAnnotation>,
    pub drag_start: Option<NormPoint>,
    pub drag_current: Option<NormPoint>,
    pub selected_pin: Option<usize>,
    pub confirm_clear: bool,
    pub confirm_remove_pin: Option<usize>,
    pub image_slot: AsyncImageSlot,
    pub source_loaded: bool,
}

impl Default for AnnotatorState {
    fn default() -> Self {
        Self::sample()
    }
}

impl AnnotatorState {
    pub fn sample() -> Self {
        Self {
            tool: AnnotatorTool::Freehand,
            ink_index: 0,
            image_path: None,
            image_base64: None,
            render_annotated_png: false,
            caption: "Checkout summary header: circle anything misaligned or drop numbered pins.".to_owned(),
            entries: vec![
                AnnotationEntry::Box(BoxAnnotation {
                    color: INK_SWATCHES[3].hex.to_owned(),
                    min: NormPoint::clamped(0.56, 0.16),
                    max: NormPoint::clamped(0.89, 0.34),
                }),
                AnnotationEntry::Pin(PinAnnotation {
                    number: 1,
                    color: INK_SWATCHES[0].hex.to_owned(),
                    position: NormPoint::clamped(0.73, 0.25),
                    note: "Tighten CTA padding by 4px".to_owned(),
                }),
            ],
            active_stroke: None,
            drag_start: None,
            drag_current: None,
            selected_pin: Some(1),
            confirm_clear: false,
            confirm_remove_pin: None,
            image_slot: AsyncImageSlot::None,
            source_loaded: true,
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let image_path = params
            .get("imagePath")
            .or_else(|| params.get("image_path"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let image_base64 = params
            .get("imageBase64")
            .or_else(|| params.get("image_base64"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let render_annotated_png = params
            .get("renderAnnotatedPng")
            .or_else(|| params.get("render_annotated_png"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let caption = params
            .get("caption")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let has_source = image_path.is_some() || image_base64.is_some();
        Self {
            tool: AnnotatorTool::Freehand,
            ink_index: 0,
            image_path,
            image_base64,
            render_annotated_png,
            caption,
            entries: Vec::new(),
            active_stroke: None,
            drag_start: None,
            drag_current: None,
            selected_pin: None,
            confirm_clear: false,
            confirm_remove_pin: None,
            image_slot: AsyncImageSlot::None,
            source_loaded: !has_source,
        }
    }

    pub fn active_ink(&self) -> InkSwatch {
        INK_SWATCHES[self.ink_index.min(INK_SWATCHES.len() - 1)]
    }

    pub fn next_pin_number(&self) -> usize {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                AnnotationEntry::Pin(pin) => Some(pin.number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn undo(&mut self) {
        if self.entries.pop().is_some() {
            self.selected_pin = self.entries.iter().rposition(|e| matches!(e, AnnotationEntry::Pin(_)));
            self.confirm_clear = false;
            self.confirm_remove_pin = None;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.active_stroke = None;
        self.drag_start = None;
        self.drag_current = None;
        self.selected_pin = None;
        self.confirm_clear = false;
        self.confirm_remove_pin = None;
    }

    pub fn to_response_json(&self) -> Value {
        let mut strokes = Vec::new();
        let mut arrows = Vec::new();
        let mut boxes = Vec::new();
        let mut pins = Vec::new();
        for entry in &self.entries {
            match entry {
                AnnotationEntry::Stroke(s) => strokes.push(s),
                AnnotationEntry::Arrow(a) => arrows.push(a),
                AnnotationEntry::Box(b) => boxes.push(b),
                AnnotationEntry::Pin(p) => pins.push(p),
            }
        }
        let mut out = json!({
            "coordinateSpace": "normalized_0_1",
            "strokes": strokes,
            "arrows": arrows,
            "boxes": boxes,
            "pins": pins,
            "totalAnnotations": self.entries.len(),
        });
        if let Some(path) = &self.image_path {
            out["imagePath"] = Value::String(path.clone());
        }
        if self.render_annotated_png
            && let Some(png_b64) = render_annotator_png_base64(self)
        {
            out["annotatedPngBase64"] = Value::String(png_b64);
        }
        out
    }
}

/// Renders a compact annotated PNG into base64 when requested on submit (never called in hot frames).
pub fn render_annotator_png_base64(state: &AnnotatorState) -> Option<String> {
    use base64::Engine as _;
    use image::{ImageBuffer, Rgba};
    let w: u32 = 640;
    let h: u32 = 400;
    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_pixel(w, h, Rgba([24, 28, 36, 255]));

    let plot = |buf: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, x: i32, y: i32, c: Color32, r: i32| {
        let [cr, cg, cb, ca] = c.to_array();
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    let px = x + dx;
                    let py = y + dy;
                    if px >= 0 && py >= 0 && (px as u32) < w && (py as u32) < h {
                        buf.put_pixel(px as u32, py as u32, Rgba([cr, cg, cb, ca]));
                    }
                }
            }
        }
    };
    let line = |buf: &mut ImageBuffer<Rgba<u8>, Vec<u8>>, a: NormPoint, b: NormPoint, c: Color32| {
        let x0 = a.x * (w - 1) as f32;
        let y0 = a.y * (h - 1) as f32;
        let x1 = b.x * (w - 1) as f32;
        let y1 = b.y * (h - 1) as f32;
        let steps = ((x1 - x0).hypot(y1 - y0).ceil() as usize).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            plot(buf, (x0 + (x1 - x0) * t) as i32, (y0 + (y1 - y0) * t) as i32, c, 2);
        }
    };

    for entry in &state.entries {
        match entry {
            AnnotationEntry::Stroke(s) => {
                let c = ink_color_from_hex(&s.color);
                for win in s.points.windows(2) {
                    line(&mut img, win[0], win[1], c);
                }
            }
            AnnotationEntry::Arrow(a) => {
                let c = ink_color_from_hex(&a.color);
                line(&mut img, a.start, a.end, c);
                plot(&mut img, (a.end.x * (w - 1) as f32) as i32, (a.end.y * (h - 1) as f32) as i32, c, 5);
            }
            AnnotationEntry::Box(b) => {
                let c = ink_color_from_hex(&b.color);
                let tl = NormPoint::clamped(b.min.x.min(b.max.x), b.min.y.min(b.max.y));
                let br = NormPoint::clamped(b.min.x.max(b.max.x), b.min.y.max(b.max.y));
                let tr = NormPoint::clamped(br.x, tl.y);
                let bl = NormPoint::clamped(tl.x, br.y);
                line(&mut img, tl, tr, c);
                line(&mut img, tr, br, c);
                line(&mut img, br, bl, c);
                line(&mut img, bl, tl, c);
            }
            AnnotationEntry::Pin(p) => {
                let c = ink_color_from_hex(&p.color);
                plot(&mut img, (p.position.x * (w - 1) as f32) as i32, (p.position.y * (h - 1) as f32) as i32, c, 8);
            }
        }
    }

    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()))
}

// ---------------------------------------------------------------------------
// Widget #2: Visual Layout & Spacing Nudger ("Direct Manipulation Tweaker")
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NudgerToken {
    pub key: String,
    pub label: String,
    pub value: f32,
    pub default_value: f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub unit: String,
}

impl Default for NudgerToken {
    fn default() -> Self {
        Self {
            key: "padding".to_owned(),
            label: "Padding".to_owned(),
            value: 16.0,
            default_value: 16.0,
            min: 0.0,
            max: 48.0,
            step: 1.0,
            unit: "px".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct NudgerState {
    pub tokens: Vec<NudgerToken>,
    pub accent_hex: String,
    pub default_accent_hex: String,
    pub accent_swatches: Vec<(String, String)>,
    pub preview_title: String,
    pub preview_body: String,
}

impl Default for NudgerState {
    fn default() -> Self {
        Self::sample()
    }
}

impl NudgerState {
    pub fn sample() -> Self {
        Self {
            tokens: vec![
                NudgerToken { key: "width".into(), label: "Card width".into(), value: 270.0, default_value: 270.0, min: 180.0, max: 380.0, step: 2.0, unit: "px".into() },
                NudgerToken { key: "padding".into(), label: "Inner padding".into(), value: 18.0, default_value: 18.0, min: 6.0, max: 36.0, step: 1.0, unit: "px".into() },
                NudgerToken { key: "cornerRadius".into(), label: "Corner radius".into(), value: 12.0, default_value: 12.0, min: 0.0, max: 28.0, step: 1.0, unit: "px".into() },
                NudgerToken { key: "gap".into(), label: "Element gap".into(), value: 10.0, default_value: 10.0, min: 2.0, max: 24.0, step: 1.0, unit: "px".into() },
                NudgerToken { key: "fontSize".into(), label: "Font size".into(), value: 14.0, default_value: 14.0, min: 11.0, max: 20.0, step: 0.5, unit: "px".into() },
            ],
            accent_hex: "#38BDF8".to_owned(),
            default_accent_hex: "#38BDF8".to_owned(),
            accent_swatches: vec![
                ("Sky".into(), "#38BDF8".into()),
                ("Emerald".into(), "#22C55E".into()),
                ("Amber".into(), "#F59E0B".into()),
                ("Coral".into(), "#F43F5E".into()),
                ("Violet".into(), "#8B5CF6".into()),
            ],
            preview_title: "Order summary".to_owned(),
            preview_body: "Drag the right edge, inner padding handle, or corner handle to tune spacing live.".to_owned(),
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(title) = params.get("previewTitle").and_then(Value::as_str) {
            state.preview_title = title.to_owned();
        }
        if let Some(body) = params.get("previewBody").and_then(Value::as_str) {
            state.preview_body = body.to_owned();
        }
        if let Some(accent) = params.get("accentTint").or_else(|| params.get("accentHex")).and_then(Value::as_str) {
            state.accent_hex = accent.to_owned();
            state.default_accent_hex = accent.to_owned();
        }
        if let Some(arr) = params.get("tokens").and_then(Value::as_array) {
            let parsed: Vec<NudgerToken> = arr
                .iter()
                .filter_map(|v| serde_json::from_value::<NudgerToken>(v.clone()).ok())
                .map(|mut t| {
                    if !t.min.is_finite() {
                        t.min = 0.0;
                    }
                    if !t.max.is_finite() || t.max <= t.min {
                        t.max = t.min + 100.0;
                    }
                    if !t.step.is_finite() || t.step <= 0.0 {
                        t.step = 1.0;
                    }
                    if !t.value.is_finite() {
                        t.value = t.min;
                    }
                    t.value = t.value.clamp(t.min, t.max);
                    t.default_value = t.value;
                    t
                })
                .collect();
            if !parsed.is_empty() {
                state.tokens = parsed;
            }
        }
        state
    }

    pub fn token_value(&self, key: &str, fallback: f32) -> f32 {
        self.tokens
            .iter()
            .find(|t| t.key == key)
            .map_or(fallback, |t| t.value)
    }

    pub fn set_token_value(&mut self, key: &str, val: f32) -> bool {
        if let Some(token) = self.tokens.iter_mut().find(|t| t.key == key) {
            let snapped = ((val / token.step).round() * token.step).clamp(token.min, token.max);
            if (token.value - snapped).abs() > f32::EPSILON {
                token.value = snapped;
                return true;
            }
        }
        false
    }

    pub fn reset(&mut self) {
        for token in &mut self.tokens {
            token.value = token.default_value;
        }
        self.accent_hex = self.default_accent_hex.clone();
    }

    pub fn to_response_json(&self) -> Value {
        let mut map = Map::new();
        for token in &self.tokens {
            let rounded = (f64::from(token.value) * 100.0).round() / 100.0;
            map.insert(token.key.clone(), json!(rounded));
        }
        map.insert("accentTint".to_owned(), Value::String(self.accent_hex.clone()));
        Value::Object(map)
    }
}

// ---------------------------------------------------------------------------
// Widget #3: 2D Tradeoff Pad ("Nudge the Dot")
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TradeoffAnchor {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub struct TradeoffState {
    pub x: f32,
    pub y: f32,
    pub default_x: f32,
    pub default_y: f32,
    pub left_label: String,
    pub right_label: String,
    pub top_label: String,
    pub bottom_label: String,
    pub anchors: Vec<TradeoffAnchor>,
}

impl Default for TradeoffState {
    fn default() -> Self {
        Self::sample()
    }
}

impl TradeoffState {
    pub fn sample() -> Self {
        Self {
            x: 0.68,
            y: 0.72,
            default_x: 0.5,
            default_y: 0.5,
            left_label: "Minimal Diff".into(),
            right_label: "Full Refactor".into(),
            top_label: "Max Speed".into(),
            bottom_label: "Max Safety".into(),
            anchors: vec![
                TradeoffAnchor { id: "hotfix".into(), label: "Quick Hotfix".into(), x: 0.18, y: 0.82 },
                TradeoffAnchor { id: "careful_patch".into(), label: "Careful Patch".into(), x: 0.22, y: 0.20 },
                TradeoffAnchor { id: "perf_rewrite".into(), label: "Perf Rewrite".into(), x: 0.82, y: 0.82 },
                TradeoffAnchor { id: "clean_arch".into(), label: "Clean Architecture".into(), x: 0.80, y: 0.22 },
            ],
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(v) = params.get("leftLabel").and_then(Value::as_str) { state.left_label = v.to_owned(); }
        if let Some(v) = params.get("rightLabel").and_then(Value::as_str) { state.right_label = v.to_owned(); }
        if let Some(v) = params.get("topLabel").and_then(Value::as_str) { state.top_label = v.to_owned(); }
        if let Some(v) = params.get("bottomLabel").and_then(Value::as_str) { state.bottom_label = v.to_owned(); }
        if let Some(v) = params.get("x").and_then(Value::as_f64)
            && v.is_finite()
        {
            state.x = (v as f32).clamp(0.0, 1.0);
            state.default_x = state.x;
        }
        if let Some(v) = params.get("y").and_then(Value::as_f64)
            && v.is_finite()
        {
            state.y = (v as f32).clamp(0.0, 1.0);
            state.default_y = state.y;
        }
        if let Some(arr) = params.get("anchors").and_then(Value::as_array) {
            state.anchors = arr
                .iter()
                .filter_map(|v| serde_json::from_value::<TradeoffAnchor>(v.clone()).ok())
                .map(|mut a| {
                    a.x = if a.x.is_finite() { a.x.clamp(0.0, 1.0) } else { 0.5 };
                    a.y = if a.y.is_finite() { a.y.clamp(0.0, 1.0) } else { 0.5 };
                    a
                })
                .collect();
        }
        state
    }

    pub fn reset(&mut self) {
        self.x = self.default_x;
        self.y = self.default_y;
    }

    pub fn quadrant_summary(&self) -> String {
        let horiz = if self.x < 0.45 {
            &self.left_label
        } else if self.x > 0.55 {
            &self.right_label
        } else {
            "Balanced"
        };
        let vert = if self.y < 0.45 {
            &self.bottom_label
        } else if self.y > 0.55 {
            &self.top_label
        } else {
            "Balanced"
        };
        format!("{horiz} · {vert}")
    }

    pub fn nearest_anchor(&self) -> Option<&TradeoffAnchor> {
        self.anchors.iter().min_by(|a, b| {
            let da = (a.x - self.x).hypot(a.y - self.y);
            let db = (b.x - self.x).hypot(b.y - self.y);
            da.total_cmp(&db)
        })
    }

    pub fn to_response_json(&self) -> Value {
        let rx = (f64::from(self.x) * 1000.0).round() / 1000.0;
        let ry = (f64::from(self.y) * 1000.0).round() / 1000.0;
        let nearest = self.nearest_anchor().map(|a| {
            json!({
                "id": a.id,
                "label": a.label,
                "distance": ((f64::from((a.x - self.x).hypot(a.y - self.y))) * 1000.0).round() / 1000.0,
            })
        });
        json!({
            "x": rx,
            "y": ry,
            "quadrant": self.quadrant_summary(),
            "nearestAnchor": nearest,
        })
    }
}

// ---------------------------------------------------------------------------
// Widget #4: Visual A/B & Before/After Picker ("Swipe Diff & Variants")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbPickerMode {
    #[default]
    Swipe,
    SideBySide,
    Variants,
    #[serde(other)]
    Unknown,
}

impl AbPickerMode {
    pub const ALL: [Self; 3] = [Self::Swipe, Self::SideBySide, Self::Variants];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Swipe => "Swipe diff",
            Self::SideBySide => "Side by side",
            Self::Variants => "Variants",
            Self::Unknown => "Swipe diff",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AbVariant {
    pub id: String,
    pub label: String,
    pub summary: String,
    pub accent_hex: String,
    pub badge: String,
    pub image_path: Option<String>,
    pub image_base64: Option<String>,
    pub metrics: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct AbPickerState {
    pub mode: AbPickerMode,
    pub split: f32,
    pub zoom: f32,
    pub variants: Vec<AbVariant>,
    pub selected_id: String,
    pub starred_id: Option<String>,
    pub note: String,
    pub annotations: Option<Value>,
    pub annotating: Option<Box<AnnotatorState>>,
}

impl Default for AbPickerState {
    fn default() -> Self {
        Self::sample()
    }
}

impl AbPickerState {
    pub fn sample() -> Self {
        let variants = vec![
            AbVariant {
                id: "variant_a".into(),
                label: "Variant A · Compact Rail".into(),
                summary: "Tighter 32px tab rows, pinned status badges, high information density.".into(),
                accent_hex: "#38BDF8".into(),
                badge: "Before".into(),
                image_path: None,
                image_base64: None,
                metrics: vec!["12 tabs visible".into(), "412 µs CPU".into()],
            },
            AbVariant {
                id: "variant_b".into(),
                label: "Variant B · Glass Pill Rail".into(),
                summary: "Frosted pill groups, generous breathing room, quick-glance unread dots.".into(),
                accent_hex: "#22C55E".into(),
                badge: "After".into(),
                image_path: None,
                image_base64: None,
                metrics: vec!["9 tabs visible".into(), "435 µs CPU".into()],
            },
            AbVariant {
                id: "variant_c".into(),
                label: "Variant C · Split Summary".into(),
                summary: "Two-line tab cards with live model badge and branch pill.".into(),
                accent_hex: "#A855F7".into(),
                badge: "Alt".into(),
                image_path: None,
                image_base64: None,
                metrics: vec!["7 tabs visible".into(), "448 µs CPU".into()],
            },
        ];
        Self {
            mode: AbPickerMode::Swipe,
            split: 0.5,
            zoom: 1.0,
            selected_id: "variant_b".into(),
            starred_id: Some("variant_b".into()),
            variants,
            note: String::new(),
            annotations: None,
            annotating: None,
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(mode_str) = params.get("mode").and_then(Value::as_str)
            && let Ok(mode) = serde_json::from_value::<AbPickerMode>(Value::String(mode_str.to_owned()))
            && mode != AbPickerMode::Unknown
        {
            state.mode = mode;
        }
        if let Some(arr) = params.get("variants").and_then(Value::as_array) {
            let parsed: Vec<AbVariant> = arr
                .iter()
                .filter_map(|v| serde_json::from_value::<AbVariant>(v.clone()).ok())
                .filter(|v| !v.id.is_empty())
                .take(4)
                .collect();
            if parsed.len() >= 2 {
                state.selected_id = parsed[0].id.clone();
                state.starred_id = None;
                state.variants = parsed;
            }
        }
        state
    }

    pub fn selected_variant(&self) -> Option<&AbVariant> {
        self.variants.iter().find(|v| v.id == self.selected_id).or_else(|| self.variants.first())
    }

    pub fn start_annotating(&mut self) {
        let v = self.selected_variant().cloned();
        let mut ann = AnnotatorState::from_params(&json!({
            "imagePath": v.as_ref().and_then(|x| x.image_path.clone()),
            "imageBase64": v.as_ref().and_then(|x| x.image_base64.clone()),
            "caption": v.as_ref().map(|x| format!("Annotating {}", x.label)).unwrap_or_default(),
        }));
        ann.source_loaded = v.as_ref().is_none_or(|x| x.image_path.is_none() && x.image_base64.is_none());
        self.annotating = Some(Box::new(ann));
    }

    pub fn to_response_json(&self) -> Value {
        let mut out = json!({
            "selectedVariantId": self.selected_id,
            "starredVariantId": self.starred_id,
            "mode": self.mode,
            "zoom": (f64::from(self.zoom) * 100.0).round() / 100.0,
            "note": self.note.trim(),
        });
        if let Some(ann) = &self.annotations {
            out["annotations"] = ann.clone();
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Widget #5: Interactive Flow & Architecture Sketchpad ("Drag Nodes & Wires")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SketchTool {
    #[default]
    Move,
    Connect,
    Sticky,
    CrossOut,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SketchNode {
    pub id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub crossed_out: bool,
    pub sticky_note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SketchEdge {
    pub from: String,
    pub to: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct SketchSnapshot {
    pub nodes: Vec<SketchNode>,
    pub edges: Vec<SketchEdge>,
}

#[derive(Clone, Debug)]
pub struct SketchpadState {
    pub tool: SketchTool,
    pub nodes: Vec<SketchNode>,
    pub edges: Vec<SketchEdge>,
    pub selected_node: Option<String>,
    pub connect_from: Option<String>,
    pub undo_stack: Vec<SketchSnapshot>,
    pub next_node_seq: usize,
}

impl Default for SketchpadState {
    fn default() -> Self {
        Self::sample()
    }
}

impl SketchpadState {
    pub fn sample() -> Self {
        Self {
            tool: SketchTool::Move,
            nodes: vec![
                SketchNode { id: "agent".into(), label: "Coding Agent".into(), x: 0.16, y: 0.34, crossed_out: false, sticky_note: "Calls visual_ask".into() },
                SketchNode { id: "broker".into(), label: "Plugin Broker".into(), x: 0.48, y: 0.28, crossed_out: false, sticky_note: String::new() },
                SketchNode { id: "hexu-ui".into(), label: "Hexu Native".into(), x: 0.80, y: 0.34, crossed_out: false, sticky_note: "60-360 FPS".into() },
                SketchNode { id: "cache".into(), label: "Legacy Polling".into(), x: 0.48, y: 0.74, crossed_out: true, sticky_note: "Replaced by push sub".into() },
            ],
            edges: vec![
                SketchEdge { from: "agent".into(), to: "broker".into(), label: "RPC".into() },
                SketchEdge { from: "broker".into(), to: "hexu-ui".into(), label: "Watch".into() },
                SketchEdge { from: "hexu-ui".into(), to: "broker".into(), label: "Reply".into() },
            ],
            selected_node: Some("broker".into()),
            connect_from: None,
            undo_stack: Vec::new(),
            next_node_seq: 5,
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(arr) = params.get("nodes").and_then(Value::as_array) {
            let nodes: Vec<SketchNode> = arr
                .iter()
                .filter_map(|v| serde_json::from_value::<SketchNode>(v.clone()).ok())
                .filter(|n| !n.id.is_empty())
                .map(|mut n| {
                    n.x = n.x.clamp(0.06, 0.94);
                    n.y = n.y.clamp(0.08, 0.92);
                    n
                })
                .collect();
            if !nodes.is_empty() {
                state.next_node_seq = nodes.len() + 1;
                state.selected_node = Some(nodes[0].id.clone());
                state.nodes = nodes;
                state.edges = params
                    .get("edges")
                    .and_then(Value::as_array)
                    .map(|e| {
                        e.iter()
                            .filter_map(|v| serde_json::from_value::<SketchEdge>(v.clone()).ok())
                            .filter(|edge| {
                                !edge.from.is_empty()
                                    && !edge.to.is_empty()
                                    && edge.from != edge.to
                                    && state.nodes.iter().any(|n| n.id == edge.from)
                                    && state.nodes.iter().any(|n| n.id == edge.to)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
        }
        state
    }

    pub fn push_undo(&mut self) {
        if self.undo_stack.len() >= 32 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(SketchSnapshot {
            nodes: self.nodes.clone(),
            edges: self.edges.clone(),
        });
    }

    pub fn undo(&mut self) -> bool {
        if let Some(snap) = self.undo_stack.pop() {
            self.nodes = snap.nodes;
            self.edges = snap.edges;
            self.connect_from = None;
            if self
                .selected_node
                .as_ref()
                .is_some_and(|id| !self.nodes.iter().any(|n| n.id == *id))
            {
                self.selected_node = self.nodes.first().map(|n| n.id.clone());
            }
            true
        } else {
            false
        }
    }

    pub fn add_node(&mut self) {
        self.push_undo();
        let seq = self.next_node_seq;
        self.next_node_seq += 1;
        let id = format!("node_{seq}");
        let offset = ((seq % 5) as f32) * 0.08;
        self.nodes.push(SketchNode {
            id: id.clone(),
            label: format!("Step {seq}"),
            x: (0.24 + offset).clamp(0.12, 0.88),
            y: (0.58 + ((seq % 3) as f32) * 0.07).clamp(0.14, 0.86),
            crossed_out: false,
            sticky_note: String::new(),
        });
        self.selected_node = Some(id);
    }

    pub fn connect_nodes(&mut self, from: &str, to: &str) -> bool {
        if from == to {
            return false;
        }
        if !self.nodes.iter().any(|n| n.id == from) || !self.nodes.iter().any(|n| n.id == to) {
            return false;
        }
        if self.edges.iter().any(|e| e.from == from && e.to == to) {
            return false;
        }
        self.push_undo();
        self.edges.push(SketchEdge {
            from: from.to_owned(),
            to: to.to_owned(),
            label: String::new(),
        });
        true
    }

    pub fn toggle_cross_out(&mut self, id: &str) {
        if self.nodes.iter().any(|n| n.id == id) {
            self.push_undo();
            if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
                node.crossed_out = !node.crossed_out;
            }
        }
    }

    pub fn to_response_json(&self) -> Value {
        json!({
            "nodes": self.nodes,
            "edges": self.edges,
        })
    }
}

// ---------------------------------------------------------------------------
// Widget #6: Drag-to-Sort Priority Board ("Now / Next / Skip")
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PriorityColumn {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PriorityItem {
    pub id: String,
    pub title: String,
    pub tag: String,
    pub column: String,
}

#[derive(Clone, Debug)]
pub struct PriorityBoardState {
    pub columns: Vec<PriorityColumn>,
    pub items: Vec<PriorityItem>,
    pub selected_item: Option<String>,
    pub dragging_item: Option<String>,
}

impl Default for PriorityBoardState {
    fn default() -> Self {
        Self::sample()
    }
}

impl PriorityBoardState {
    pub fn sample() -> Self {
        Self {
            columns: vec![
                PriorityColumn { id: "do_now".into(), title: "Do Now".into() },
                PriorityColumn { id: "next".into(), title: "Next".into() },
                PriorityColumn { id: "skip".into(), title: "Skip".into() },
            ],
            items: vec![
                PriorityItem { id: "fix_race".into(), title: "Fix WS reconnect race".into(), tag: "bug".into(), column: "do_now".into() },
                PriorityItem { id: "wire_tests".into(), title: "Add wire protocol tests".into(), tag: "tests".into(), column: "do_now".into() },
                PriorityItem { id: "glass_blur".into(), title: "Tune Liquid Glass blur".into(), tag: "ui".into(), column: "next".into() },
                PriorityItem { id: "bench_doc".into(), title: "Update bench numbers".into(), tag: "docs".into(), column: "next".into() },
                PriorityItem { id: "legacy_shim".into(), title: "Drop old Node shim".into(), tag: "cleanup".into(), column: "skip".into() },
            ],
            selected_item: Some("fix_race".into()),
            dragging_item: None,
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(cols) = params.get("columns").and_then(Value::as_array) {
            let parsed: Vec<PriorityColumn> = cols
                .iter()
                .filter_map(|v| serde_json::from_value::<PriorityColumn>(v.clone()).ok())
                .filter(|c| !c.id.is_empty())
                .collect();
            if !parsed.is_empty() {
                state.columns = parsed;
            }
        }
        if let Some(items) = params.get("items").and_then(Value::as_array) {
            let default_col = state.columns.first().map(|c| c.id.clone()).unwrap_or_else(|| "do_now".into());
            let parsed: Vec<PriorityItem> = items
                .iter()
                .filter_map(|v| serde_json::from_value::<PriorityItem>(v.clone()).ok())
                .filter(|i| !i.id.is_empty())
                .map(|mut i| {
                    if !state.columns.iter().any(|c| c.id == i.column) {
                        i.column = default_col.clone();
                    }
                    i
                })
                .collect();
            if !parsed.is_empty() {
                state.selected_item = Some(parsed[0].id.clone());
                state.items = parsed;
            }
        } else if let Some(default_col) = state.columns.first().map(|c| c.id.clone()) {
            for item in &mut state.items {
                if !state.columns.iter().any(|c| c.id == item.column) {
                    item.column = default_col.clone();
                }
            }
        }
        state
    }

    pub fn items_in_column(&self, col_id: &str) -> Vec<&PriorityItem> {
        self.items.iter().filter(|item| item.column == col_id).collect()
    }

    /// Moves `item_id` one step up (`delta = -1`) or down (`delta = 1`) within its column.
    pub fn move_within_column(&mut self, item_id: &str, delta: isize) -> bool {
        let Some(col) = self.items.iter().find(|i| i.id == item_id).map(|i| i.column.clone()) else {
            return false;
        };
        let col_indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| (item.column == col).then_some(idx))
            .collect();
        let Some(pos_in_col) = col_indices.iter().position(|&idx| self.items[idx].id == item_id) else {
            return false;
        };
        let target_pos = pos_in_col as isize + delta;
        if target_pos < 0 || target_pos >= col_indices.len() as isize {
            return false;
        }
        let a = col_indices[pos_in_col];
        let b = col_indices[target_pos as usize];
        self.items.swap(a, b);
        true
    }

    /// Moves `item_id` to an adjacent column (`delta = -1` left, `+1` right).
    pub fn move_across_columns(&mut self, item_id: &str, delta: isize) -> bool {
        let Some(idx) = self.items.iter().position(|i| i.id == item_id) else {
            return false;
        };
        let Some(col_idx) = self.columns.iter().position(|c| c.id == self.items[idx].column) else {
            return false;
        };
        let target_col_idx = col_idx as isize + delta;
        if target_col_idx < 0 || target_col_idx >= self.columns.len() as isize {
            return false;
        }
        let target_col = self.columns[target_col_idx as usize].id.clone();
        self.move_item_to_column(item_id, &target_col, None)
    }

    /// Moves `item_id` into `target_col`, optionally before `before_item_id`.
    pub fn move_item_to_column(&mut self, item_id: &str, target_col: &str, before_item_id: Option<&str>) -> bool {
        if !self.columns.iter().any(|c| c.id == target_col) {
            return false;
        }
        let Some(src_idx) = self.items.iter().position(|i| i.id == item_id) else {
            return false;
        };
        if before_item_id == Some(item_id) {
            return false;
        }
        let mut item = self.items.remove(src_idx);
        item.column = target_col.to_owned();
        if let Some(before_id) = before_item_id
            && let Some(dst_idx) = self.items.iter().position(|i| i.id == before_id)
        {
            self.items.insert(dst_idx, item);
        } else {
            self.items.push(item);
        }
        true
    }

    pub fn to_response_json(&self) -> Value {
        let mut ordered: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for col in &self.columns {
            ordered.insert(col.id.clone(), Vec::new());
        }
        for item in &self.items {
            ordered.entry(item.column.clone()).or_default().push(item.id.clone());
        }
        json!({ "columns": ordered })
    }
}

// ---------------------------------------------------------------------------
// Widget #7: Motion & Timing Curve Tweaker ("Feel the Easing")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct EasingPreset {
    pub name: &'static str,
    pub bezier: [f32; 4],
    pub duration_ms: u32,
}

pub const EASING_PRESETS: [EasingPreset; 4] = [
    EasingPreset { name: "Snappy", bezier: [0.20, 0.90, 0.25, 1.00], duration_ms: 240 },
    EasingPreset { name: "Spring", bezier: [0.22, 1.32, 0.36, 1.00], duration_ms: 420 },
    EasingPreset { name: "Gentle", bezier: [0.40, 0.00, 0.20, 1.00], duration_ms: 520 },
    EasingPreset { name: "Linear", bezier: [0.00, 0.00, 1.00, 1.00], duration_ms: 350 },
];

#[derive(Clone, Debug)]
pub struct MotionCurveState {
    pub bezier: [f32; 4],
    pub duration_ms: u32,
    pub preset: String,
    pub playing: bool,
    pub scrub_t: f32,
    pub elapsed: f64,
    pub last_frame_time: Option<f64>,
}

impl Default for MotionCurveState {
    fn default() -> Self {
        Self::sample()
    }
}

impl MotionCurveState {
    pub fn sample() -> Self {
        Self {
            bezier: EASING_PRESETS[0].bezier,
            duration_ms: EASING_PRESETS[0].duration_ms,
            preset: EASING_PRESETS[0].name.to_owned(),
            playing: true,
            scrub_t: 0.35,
            elapsed: 0.0,
            last_frame_time: None,
        }
    }

    pub fn from_params(params: &Value) -> Self {
        let mut state = Self::sample();
        if let Some(arr) = params.get("bezier").and_then(Value::as_array)
            && arr.len() == 4
            && let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                arr[0].as_f64().filter(|v| v.is_finite()),
                arr[1].as_f64().filter(|v| v.is_finite()),
                arr[2].as_f64().filter(|v| v.is_finite()),
                arr[3].as_f64().filter(|v| v.is_finite()),
            )
        {
            state.bezier = [
                (x1 as f32).clamp(0.0, 1.0),
                (y1 as f32).clamp(-0.5, 1.5),
                (x2 as f32).clamp(0.0, 1.0),
                (y2 as f32).clamp(-0.5, 1.5),
            ];
            state.preset = "Custom".to_owned();
        }
        if let Some(ms) = params.get("durationMs").and_then(Value::as_u64) {
            state.duration_ms = (ms as u32).clamp(80, 2000);
        }
        if let Some(preset_name) = params.get("preset").and_then(Value::as_str)
            && let Some(found) = EASING_PRESETS.iter().find(|p| p.name.eq_ignore_ascii_case(preset_name))
        {
            state.apply_preset(*found);
        }
        state
    }

    pub fn apply_preset(&mut self, preset: EasingPreset) {
        self.bezier = preset.bezier;
        self.duration_ms = preset.duration_ms;
        self.preset = preset.name.to_owned();
    }

    /// Evaluates the cubic-bezier easing curve `y(x)` for normalized time `t` in `[0.0..=1.0]`.
    pub fn evaluate(&self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        let [x1, y1, x2, y2] = self.bezier;
        // Solve BezierX(u) = x via Newton-Raphson with binary search fallback.
        let sample_x = |u: f32| -> f32 {
            let inv = 1.0 - u;
            3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u
        };
        let sample_dx = |u: f32| -> f32 {
            let inv = 1.0 - u;
            3.0 * inv * inv * x1 + 6.0 * inv * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
        };
        let sample_y = |u: f32| -> f32 {
            let inv = 1.0 - u;
            3.0 * inv * inv * u * y1 + 3.0 * inv * u * u * y2 + u * u * u
        };
        let mut u = x;
        for _ in 0..6 {
            let err = sample_x(u) - x;
            if err.abs() < 1e-4 {
                return sample_y(u);
            }
            let d = sample_dx(u);
            if d.abs() < 1e-5 {
                break;
            }
            u = (u - err / d).clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..10 {
            let mid = 0.5 * (lo + hi);
            if sample_x(mid) < x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        sample_y(0.5 * (lo + hi))
    }

    /// Advances playback using clamped `f64` elapsed time ONLY when motion is enabled and playing.
    /// Returns normalized progress `t` in `[0.0..=1.0]`.
    pub fn progress(&mut self, now_secs: f64, motion_on: bool) -> f32 {
        if !motion_on || !self.playing {
            self.last_frame_time = None;
            return self.scrub_t.clamp(0.0, 1.0);
        }
        if let Some(prev) = self.last_frame_time {
            let dt = (now_secs - prev).clamp(0.0, 0.05);
            self.elapsed += dt;
        }
        self.last_frame_time = Some(now_secs);
        let dur_secs = (f64::from(self.duration_ms.max(80)) / 1000.0) + 0.45;
        let cycle = self.elapsed % dur_secs;
        let active_secs = f64::from(self.duration_ms.max(80)) / 1000.0;
        let t = (cycle / active_secs).clamp(0.0, 1.0) as f32;
        self.scrub_t = t;
        t
    }

    pub fn to_response_json(&self) -> Value {
        let round3 = |v: f32| (f64::from(v) * 1000.0).round() / 1000.0;
        json!({
            "bezier": [
                round3(self.bezier[0]),
                round3(self.bezier[1]),
                round3(self.bezier[2]),
                round3(self.bezier[3]),
            ],
            "durationMs": self.duration_ms,
            "preset": self.preset,
        })
    }
}

// ---------------------------------------------------------------------------
// Unified widget enum & session container
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum WidgetState {
    Annotator(AnnotatorState),
    Nudger(NudgerState),
    Tradeoff(TradeoffState),
    AbPicker(AbPickerState),
    Sketchpad(SketchpadState),
    PriorityBoard(PriorityBoardState),
    MotionCurve(MotionCurveState),
    Unknown(String),
}

impl WidgetState {
    pub fn from_request(kind: VisualAskKind, params: &Value) -> Self {
        match kind {
            VisualAskKind::Annotator => Self::Annotator(AnnotatorState::from_params(params)),
            VisualAskKind::Nudger => Self::Nudger(NudgerState::from_params(params)),
            VisualAskKind::Tradeoff => Self::Tradeoff(TradeoffState::from_params(params)),
            VisualAskKind::AbPicker => Self::AbPicker(AbPickerState::from_params(params)),
            VisualAskKind::Sketchpad => Self::Sketchpad(SketchpadState::from_params(params)),
            VisualAskKind::PriorityBoard => Self::PriorityBoard(PriorityBoardState::from_params(params)),
            VisualAskKind::MotionCurve => Self::MotionCurve(MotionCurveState::from_params(params)),
            VisualAskKind::Unknown => Self::Unknown(params.to_string()),
        }
    }

    pub fn sample(kind: VisualAskKind) -> Self {
        match kind {
            VisualAskKind::Annotator => Self::Annotator(AnnotatorState::sample()),
            VisualAskKind::Nudger => Self::Nudger(NudgerState::sample()),
            VisualAskKind::Tradeoff => Self::Tradeoff(TradeoffState::sample()),
            VisualAskKind::AbPicker => Self::AbPicker(AbPickerState::sample()),
            VisualAskKind::Sketchpad => Self::Sketchpad(SketchpadState::sample()),
            VisualAskKind::PriorityBoard => Self::PriorityBoard(PriorityBoardState::sample()),
            VisualAskKind::MotionCurve => Self::MotionCurve(MotionCurveState::sample()),
            VisualAskKind::Unknown => Self::Unknown(String::new()),
        }
    }

    pub fn to_response_json(&self) -> Value {
        match self {
            Self::Annotator(s) => s.to_response_json(),
            Self::Nudger(s) => s.to_response_json(),
            Self::Tradeoff(s) => s.to_response_json(),
            Self::AbPicker(s) => s.to_response_json(),
            Self::Sketchpad(s) => s.to_response_json(),
            Self::PriorityBoard(s) => s.to_response_json(),
            Self::MotionCurve(s) => s.to_response_json(),
            Self::Unknown(_) => json!({}),
        }
    }
}

/// Active interactive Visual Ask session (live agent prompt or playground demo).
#[derive(Clone, Debug)]
pub struct VisualAskSession {
    pub request_id: String,
    pub kind: VisualAskKind,
    pub title: String,
    pub prompt: String,
    pub agent_id: Option<String>,
    pub widget: WidgetState,
    pub is_playground: bool,
    pub submitting: bool,
    pub dirty: bool,
}

impl VisualAskSession {
    pub fn from_request(req: VisualAskRequest) -> Self {
        let title = if req.title.trim().is_empty() {
            req.kind.label().to_owned()
        } else {
            req.title
        };
        let widget = WidgetState::from_request(req.kind, &req.params);
        Self {
            request_id: req.request_id,
            kind: req.kind,
            title,
            prompt: req.prompt,
            agent_id: req.agent_id,
            widget,
            is_playground: false,
            submitting: false,
            dirty: false,
        }
    }

    pub fn playground(kind: VisualAskKind) -> Self {
        Self {
            request_id: format!("playground-{}", kind.key()),
            kind,
            title: kind.label().to_owned(),
            prompt: kind.subtitle().to_owned(),
            agent_id: None,
            widget: WidgetState::sample(kind),
            is_playground: true,
            submitting: false,
            dirty: false,
        }
    }
}
