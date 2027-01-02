use crate::clipboard::write_clipboard_text;
use crate::display::{error_text, home_relative};
use crate::highlight::{LineHighlighter, Tokens, append_line, is_ready, prepare, tokens};
use crate::icons::{FileIcon, Icon};
use crate::session::kept_scroll;
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::explorer::{sub_bar, sub_bar_height};
use crate::ui::find;
use crate::ui::widgets::{
    ButtonKind, IconButton, MenuRow, ScrollKey, TextButton, Tone, cached_no_wrap_galley,
    copy_button, dialog_backdrop, empty_state, frame_ctx_uid, hairline, hover_fill, menu_row,
    notice, paint_edge_fade, paint_file_icon, paint_icon, paint_spinner, paint_truncated_text,
    row_galley_top, scroll_with_key, segmented_control, titled_block,
};
use crate::win2k;
use crate::winxp;
use egui::emath::GuiRounding as _;
use egui::layers::ShapeIdx;
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Galley, Id, Layout, Margin, PointerButton,
    Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextFormat, Ui, UiBuilder, Vec2,
    ViewportId, pos2,
    text::{ByteIndex, LayoutJob, LayoutSection},
    vec2,
};
use fastframe_fonts::Weight;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The finished lines of a code block shaped incrementally as `PlacedRow`s.
/// While a code block streams, only newly completed lines and the trailing line are highlighted
/// and shaped; finished `Arc<Row>`s are retained in place without cloning or re-hashing prior
/// `LayoutSection`s.
#[derive(Clone, Debug)]
struct CodeLines {
    gkey: GalleyCacheKey,
    /// Highlighter state right after the lines in `tokens`.
    highlighter: Option<LineHighlighter>,
    /// Of the finished lines at least. They hold in all colours and sizes.
    tokens: Arc<Tokens>,
    /// Incrementally updated galley; mutated in place via `Arc::make_mut` when unique.
    galley: Arc<Galley>,
    /// Byte length of completed lines (including their `\n`s) in `galley.job.text`.
    finished_len: usize,
    finished_lines: usize,
    finished_rows: usize,
    finished_rect: Rect,
    finished_mesh_bounds: Rect,
    finished_vertices: usize,
    finished_indices: usize,
}

impl CodeLines {
    fn new(highlighter: Option<LineHighlighter>, tokens: Arc<Tokens>, gkey: GalleyCacheKey, ppp: f32) -> Self {
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        job.wrap.break_anywhere = false;
        let galley = Arc::new(Galley::concat(Arc::new(job), &[], ppp));
        Self {
            gkey,
            highlighter,
            tokens,
            galley,
            finished_len: 0,
            finished_lines: 0,
            finished_rows: 0,
            finished_rect: Rect::ZERO,
            finished_mesh_bounds: Rect::NOTHING,
            finished_vertices: 0,
            finished_indices: 0,
        }
    }

    /// Updates `self.galley` to match `code`, highlighting and shaping only lines past
    /// `self.finished_len`.
    fn update(&mut self, ui: &Ui, p: &Palette, font_size: f32, code: &str) -> Arc<Galley> {
        let ppp = f32::from_bits(self.gkey.ppp_bits);
        let format = TextFormat {
            font_id: FontId::new(font_size, FontFamily::Monospace),
            color: p.foreground,
            line_height: Some(line_height(font_size, 1.45)),
            ..Default::default()
        };
        let g = Arc::make_mut(&mut self.galley);
        g.rows.truncate(self.finished_rows);
        g.rect = self.finished_rect;
        g.mesh_bounds = self.finished_mesh_bounds;
        g.num_vertices = self.finished_vertices;
        g.num_indices = self.finished_indices;
        {
            let job = Arc::make_mut(&mut g.job);
            job.text.truncate(self.finished_len);
            job.text.push_str(&code[self.finished_len..]);
            job.wrap.max_width = f32::INFINITY;
            job.wrap.break_anywhere = false;
            job.sections.clear();
            if !job.text.is_empty() {
                job.sections.push(LayoutSection {
                    leading_space: 0.0,
                    wrap_indent: 0.0,
                    byte_range: ByteIndex(0)..ByteIndex(job.text.len()),
                    format: format.clone(),
                });
            }
        }

        if code.is_empty() {
            return Arc::clone(&self.galley);
        }

        let append_shaped = |g: &mut Galley, line: &str, spans: &[crate::highlight::Span], ends_with_newline: bool| {
            let mut line_job = LayoutJob::default();
            line_job.wrap.max_width = f32::INFINITY;
            line_job.wrap.break_anywhere = false;
            if line.is_empty() {
                line_job.append("", 0.0, format.clone());
            } else {
                append_line(&mut line_job, line, spans, &format, p);
            }
            let shaped = ui.painter().layout_job(line_job);
            let y_off = g.rect.height();
            for placed in &shaped.rows {
                let new_pos = (placed.pos + y_off * Vec2::Y).round_to_pixels(ppp);
                g.mesh_bounds |= placed.row.visuals.mesh_bounds.translate(new_pos.to_vec2());
                g.rect |= Rect::from_min_size(new_pos, placed.row.size);
                let mut row = placed.clone();
                row.pos = new_pos;
                row.ends_with_newline = ends_with_newline;
                g.rows.push(row);
            }
            g.num_vertices += shaped.num_vertices;
            g.num_indices += shaped.num_indices;
        };

        let mut rest = &code[self.finished_len..];
        while let Some((line, after)) = rest.split_once('\n') {
            if self.finished_lines == self.tokens.len() {
                let spans = self.highlighter.as_mut().map(|h| h.next_line(line));
                Arc::make_mut(&mut self.tokens).push(spans.unwrap_or_default());
            }
            append_shaped(g, line, self.tokens.line(self.finished_lines), true);
            self.finished_len += line.len() + 1;
            self.finished_lines += 1;
            rest = after;
        }
        self.finished_rows = g.rows.len();
        self.finished_rect = g.rect;
        self.finished_mesh_bounds = g.mesh_bounds;
        self.finished_vertices = g.num_vertices;
        self.finished_indices = g.num_indices;

        if self.finished_lines < self.tokens.len() {
            append_shaped(g, rest, self.tokens.line(self.finished_lines), false);
        } else {
            let highlighter = self.highlighter.clone().filter(|_| !rest.is_empty());
            let spans = highlighter.map(|mut h| h.next_line(rest));
            append_shaped(g, rest, spans.as_deref().unwrap_or(&[]), false);
        }
        g.rect = g.rect.round_ui();

        Arc::clone(&self.galley)
    }
}

fn highlight_code_job(code: &str, lang: &str, p: &Palette, font_size: f32) -> LayoutJob {
    let format = TextFormat {
        font_id: FontId::new(font_size, FontFamily::Monospace),
        color: p.foreground,
        line_height: Some(line_height(font_size, 1.45)),
        ..Default::default()
    };
    let tokens = tokens(lang, code);
    let mut job = LayoutJob::default();
    for (at, line) in code.split('\n').enumerate() {
        if at > 0 {
            job.append("\n", 0.0, format.clone());
        }
        append_line(&mut job, line, tokens.as_ref().map_or(&[], |t| t.line(at)), &format, p);
    }
    job
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutCacheKey {
    dark: bool,
    win2k: bool,
    winxp: bool,
    macos9: bool,
    tokyo_night: bool,
    catppuccin: bool,
    gruvbox: bool,
    rose_pine: bool,
    high_contrast: bool,
    nextstep: bool,
    eink: bool,
    surface0: Color32,
    code_fill: Color32,
    foreground: Color32,
    foreground_muted: Color32,
    foreground_extra_muted: Color32,
    accent: Color32,
    accent_text: Color32,
    diff_add_text: Color32,
    diff_del_text: Color32,
    text_color: Color32,
    font_size_bits: u32,
}

impl LayoutCacheKey {
    fn new(p: &Palette, font_size: f32) -> Self {
        Self::with_text_color(p, font_size, p.foreground)
    }

    fn with_text_color(p: &Palette, font_size: f32, text_color: Color32) -> Self {
        Self {
            dark: p.dark,
            win2k: p.win2k,
            winxp: p.winxp,
            macos9: p.macos9,
            tokyo_night: p.tokyo_night,
            catppuccin: p.catppuccin,
            gruvbox: p.gruvbox,
            rose_pine: p.rose_pine,
            high_contrast: p.high_contrast,
            nextstep: p.nextstep,
            eink: p.eink,
            surface0: p.surface0,
            code_fill: p.surface2,
            foreground: p.foreground,
            foreground_muted: p.foreground_muted,
            foreground_extra_muted: p.foreground_extra_muted,
            accent: p.accent_bright,
            accent_text: p.accent_text(),
            diff_add_text: p.diff_add_text,
            diff_del_text: p.diff_del_text,
            text_color,
            font_size_bits: font_size.to_bits(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GalleyCacheKey {
    layout: LayoutCacheKey,
    wrap_width_px: u32,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

/// Cache each block’s `LayoutJob` and shaped `Arc<Galley>`. Steady frames allocate nothing and shape no
/// text.
#[derive(Clone, Debug, Default)]
pub struct CachedJob {
    job_key: Option<LayoutCacheKey>,
    job: Option<Arc<LayoutJob>>,
    galley_key: Option<GalleyCacheKey>,
    galley: Option<Arc<Galley>>,
    /// Holds code without colours, as its grammar was not ready.
    plain: bool,
    /// True while code is streaming (worth caching finished lines).
    grows: bool,
    lines: Option<Box<CodeLines>>,
}

impl CachedJob {
    fn code_galley(&mut self, ui: &Ui, p: &Palette, size: f32, lang: &str, code: &str) -> Arc<Galley> {
        if (self.galley.is_none() && self.lines.is_none()) || self.plain {
            let plain = !is_ready(lang, code, ui.ctx());
            if self.plain != plain {
                *self = Self { plain, grows: self.grows, ..Self::default() };
            }
        }
        let lang = if self.plain { "" } else { lang };
        let layout_key = LayoutCacheKey::new(p, size);
        let (ppp_bits, atlas_resets) = crate::ui::widgets::frame_render_metrics(ui.ctx());
        let ctx_uid = frame_ctx_uid();
        let gkey = GalleyCacheKey {
            layout: layout_key,
            wrap_width_px: u32::MAX,
            ppp_bits,
            atlas_resets,
            ctx_uid,
        };
        if self.galley_key == Some(gkey)
            && let Some(ref g) = self.galley
            && g.text() == code
        {
            return Arc::clone(g);
        }
        if let Some(ref lines) = self.lines
            && lines.gkey == gkey
            && lines.galley.text() == code
        {
            return Arc::clone(&lines.galley);
        }

        // Drop any extra Arc reference in `self.galley` so `lines.galley` can mutate in place.
        self.galley = None;
        let ppp = f32::from_bits(ppp_bits);
        let old = self.lines.take().filter(|l| {
            code.len() >= l.finished_len
                && code.as_bytes()[..l.finished_len] == l.galley.job.text.as_bytes()[..l.finished_len]
        });
        let mut now = match old {
            Some(lines) if lines.gkey == gkey => lines,
            Some(lines) => Box::new(CodeLines::new(lines.highlighter, lines.tokens, gkey, ppp)),
            None if self.grows => Box::new(CodeLines::new(LineHighlighter::new(lang), Arc::default(), gkey, ppp)),
            None => Box::new(CodeLines::new(None, tokens(lang, code).unwrap_or_default(), gkey, ppp)),
        };
        let galley = now.update(ui, p, size, code);
        self.galley_key = Some(gkey);
        if self.grows {
            self.lines = Some(now);
        } else {
            self.galley = Some(Arc::clone(&galley));
        }
        galley
    }

    /// Takes over what still holds after code was added to the block that had the cache `old`.
    fn grow_from(&mut self, old: Self) {
        *self = Self { plain: old.plain, grows: true, lines: old.lines, ..Self::default() };
    }

    fn get_or_build_galley(
        &mut self,
        ui: &Ui,
        p: &Palette,
        font_size: f32,
        max_width: f32,
        build: impl FnOnce() -> LayoutJob,
    ) -> Arc<Galley> {
        self.get_or_build_galley_colored(ui, p, font_size, p.foreground, max_width, build)
    }

    fn get_or_build_galley_colored(
        &mut self,
        ui: &Ui,
        p: &Palette,
        font_size: f32,
        text_color: Color32,
        max_width: f32,
        build: impl FnOnce() -> LayoutJob,
    ) -> Arc<Galley> {
        let layout_key = LayoutCacheKey::with_text_color(p, font_size, text_color);
        let max_width = if max_width.is_finite() {
            max_width.max(24.0).round()
        } else {
            f32::INFINITY
        };
        let (ppp_bits, atlas_resets) = crate::ui::widgets::frame_render_metrics(ui.ctx());
        let ctx_uid = frame_ctx_uid();
        let gkey = GalleyCacheKey {
            layout: layout_key,
            wrap_width_px: if max_width.is_finite() {
                max_width as u32
            } else {
                u32::MAX
            },
            ppp_bits,
            atlas_resets,
            ctx_uid,
        };

        if self.galley_key == Some(gkey)
            && let Some(ref g) = self.galley
        {
            return Arc::clone(g);
        }

        let mut job = match &self.job {
            Some(job) if self.job_key == Some(layout_key) => (**job).clone(),
            _ => build(),
        };
        job.wrap.max_width = max_width;
        job.wrap.break_anywhere = false;

        let mut galley = ui.painter().layout_job(job);
        align_filled_rows(&mut galley);
        // The galley owns the job. Rewrapping always replaces the width above.
        self.job = Some(Arc::clone(&galley.job));
        self.job_key = Some(layout_key);
        self.galley_key = Some(gkey);
        self.galley = Some(Arc::clone(&galley));
        galley
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Strikethrough(String),
    Code(String),
    Link { label: String, url: String },
}

impl InlineSpan {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(t)
            | Self::Bold(t)
            | Self::Italic(t)
            | Self::BoldItalic(t)
            | Self::Strikethrough(t)
            | Self::Code(t) => t,
            Self::Link { label, .. } => label,
        }
    }

    /// The same style around `text`. A link becomes plain text.
    fn restyle(&self, text: String) -> Self {
        match self {
            Self::Text(_) | Self::Link { .. } => Self::Text(text),
            Self::Bold(_) => Self::Bold(text),
            Self::Italic(_) => Self::Italic(text),
            Self::BoldItalic(_) => Self::BoldItalic(text),
            Self::Strikethrough(_) => Self::Strikethrough(text),
            Self::Code(_) => Self::Code(text),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMarker {
    Bullet,
    Number(u64),
    Task(bool),
}

/// The style, scale, font atlas, and context used to measure a cell.
type TableMeasureKey = (LayoutCacheKey, u32, u32, u64);

#[derive(Clone, Debug)]
pub struct TableCell {
    spans: Vec<InlineSpan>,
    cache: CachedJob,
    natural_width: Option<(TableMeasureKey, f32)>,
    incoming: Option<Box<IncomingText>>,
}

impl TableCell {
    pub fn new(spans: Vec<InlineSpan>) -> Self {
        Self {
            spans,
            cache: CachedJob::default(),
            natural_width: None,
            incoming: None,
        }
    }
}

fn reuse_table_cells(rows: &mut [Vec<TableCell>], old: &mut [Vec<TableCell>], incoming: Option<f64>) {
    for (index, cells) in rows.iter_mut().enumerate() {
        let mut old_cells = old.get_mut(index).into_iter().flatten();
        for cell in cells {
            if let Some(old) = old_cells.next() {
                cell.incoming = old.incoming.take();
                if cell.spans == old.spans {
                    cell.cache = std::mem::take(&mut old.cache);
                    cell.natural_width = old.natural_width;
                } else if let Some(since) = incoming {
                    cell.note_incoming(span_chars(&old.spans), since);
                }
            } else if let Some(since) = incoming {
                cell.note_incoming(0, since);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum BlockKind {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    Image {
        alt: String,
        src: String,
    },
    ListItem {
        /// Lists around this item, itself included.
        depth: u8,
        /// First item of its list.
        opens_list: bool,
        marker: ListMarker,
        spans: Vec<InlineSpan>,
    },
    Table {
        alignments: Vec<Alignment>,
        /// Whether the first row is a header.
        has_header: bool,
        rows: Vec<Vec<TableCell>>,
    },
    Rule,
}

#[derive(Clone, Debug, Default)]
struct TableCache {
    natural_key: Option<TableMeasureKey>,
    measured_rows: usize,
    /// Maxima for the first `measured_rows`, excluding the final row whose markup can shrink.
    natural_cols: Vec<f32>,
    appended: bool,
    layout_key: Option<(LayoutCacheKey, u32, u32, u32, u64)>,
    widths: Vec<f32>,
    row_heights: Vec<f32>,
    #[cfg(test)]
    laid_out: usize,
    #[cfg(test)]
    measured: usize,
}

#[derive(Clone, Debug)]
struct MdBlock {
    kind: BlockKind,
    /// List nesting indent in ems.
    indent: f32,
    quoted: bool,
    cache: CachedJob,
    table_cache: Option<Box<TableCache>>,
    incoming: Option<Box<IncomingText>>,
    /// Last painted height (0 before first paint).
    height: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockGapKind {
    Rule,
    Heading,
    ListItem { depth: u8, opens_list: bool },
    Other,
}

impl BlockGapKind {
    const fn of(kind: &BlockKind) -> Self {
        match kind {
            BlockKind::Rule => Self::Rule,
            BlockKind::Heading { .. } => Self::Heading,
            BlockKind::ListItem {
                depth, opens_list, ..
            } => Self::ListItem {
                depth: *depth,
                opens_list: *opens_list,
            },
            _ => Self::Other,
        }
    }
}

/// Space above a block that follows `prev` (stack-only, zero heap allocation).
fn gap_between_kinds(prev: (BlockGapKind, f32), block: (BlockGapKind, f32)) -> f32 {
    match (prev.0, block.0) {
        (_, BlockGapKind::Rule) | (BlockGapKind::Rule, _) => 16.0,
        (BlockGapKind::Heading, BlockGapKind::Heading) => 10.0,
        (_, BlockGapKind::Heading) => 20.0,
        (BlockGapKind::Heading, _) => 8.0,
        (
            BlockGapKind::ListItem { .. },
            BlockGapKind::ListItem {
                opens_list: true,
                depth: 1,
            },
        ) => 12.0,
        (_, BlockGapKind::ListItem { depth, .. }) if prev.1 > 0.0 && depth >= 1 => 4.0,
        (BlockGapKind::ListItem { .. }, _) if block.1 > 0.0 => 6.0,
        _ => 12.0,
    }
}

fn block_kind_eq(a: &BlockKind, b: &BlockKind) -> bool {
    match (a, b) {
        (
            BlockKind::Heading {
                level: l1,
                spans: s1,
            },
            BlockKind::Heading {
                level: l2,
                spans: s2,
            },
        ) => l1 == l2 && s1 == s2,
        (BlockKind::Paragraph { spans: s1 }, BlockKind::Paragraph { spans: s2 }) => s1 == s2,
        (
            BlockKind::CodeBlock { lang: l1, code: c1 },
            BlockKind::CodeBlock { lang: l2, code: c2 },
        ) => l1 == l2 && c1 == c2,
        (BlockKind::Image { alt: a1, src: s1 }, BlockKind::Image { alt: a2, src: s2 }) => {
            a1 == a2 && s1 == s2
        }
        (
            BlockKind::ListItem {
                depth: d1,
                opens_list: o1,
                marker: m1,
                spans: s1,
            },
            BlockKind::ListItem {
                depth: d2,
                opens_list: o2,
                marker: m2,
                spans: s2,
            },
        ) => d1 == d2 && o1 == o2 && m1 == m2 && s1 == s2,
        (
            BlockKind::Table {
                alignments: a1,
                has_header: h1,
                rows: r1,
            },
            BlockKind::Table {
                alignments: a2,
                has_header: h2,
                rows: r2,
            },
        ) => {
            a1 == a2
                && h1 == h2
                && r1.len() == r2.len()
                && r1.iter().zip(r2).all(|(row1, row2)| {
                    row1.len() == row2.len()
                        && row1
                            .iter()
                            .zip(row2)
                            .all(|(c1, c2)| c1.spans == c2.spans)
                })
        }
        (BlockKind::Rule, BlockKind::Rule) => true,
        _ => false,
    }
}

/// Text sizes and tint of a rendered document.
#[derive(Clone, Copy, Debug)]
pub struct MdStyle {
    pub font_size: f32,
    pub code_font_size: f32,
    pub muted: bool,
}

#[derive(Clone, Debug)]
struct PreviewDirEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    bytes: u64,
}

#[derive(Clone)]
enum FilePreviewContent {
    Text(CachedMarkdown),
    Directory {
        entries: Vec<PreviewDirEntry>,
        truncated: bool,
    },
    Binary {
        bytes: u64,
    },
    Error(String),
}

#[derive(Clone)]
enum FilePreviewBody {
    Loading(Arc<std::sync::OnceLock<FilePreviewContent>>),
    Loaded(FilePreviewContent),
}

#[derive(Clone)]
struct FilePreviewState {
    path: PathBuf,
    anchor: Option<crate::browser::LineAnchor>,
    pending_scroll_line: Option<u32>,
    body: FilePreviewBody,
}

struct FilePreviewJob {
    path: PathBuf,
    result: Arc<std::sync::OnceLock<FilePreviewContent>>,
    ctx: egui::Context,
    #[cfg(test)]
    barrier: Option<crossbeam_channel::Sender<()>>,
}

fn file_preview_worker() -> Option<&'static crossbeam_channel::Sender<FilePreviewJob>> {
    static WORKER: std::sync::OnceLock<Option<crossbeam_channel::Sender<FilePreviewJob>>> =
        std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = crossbeam_channel::bounded::<FilePreviewJob>(16);
            std::thread::Builder::new()
                .name("hexu-ui-file-preview".into())
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    while let Ok(job) = rx.recv() {
                        #[cfg(test)]
                        if let Some(done) = job.barrier {
                            let _ = done.send(());
                            continue;
                        }
                        let content = load_file_preview(&job.path);
                        let _ = job.result.set(content);
                        job.ctx.request_repaint();
                    }
                })
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

#[cfg(test)]
pub(crate) fn wait_for_file_preview_worker() {
    if let Some(tx) = file_preview_worker() {
        let (done, wait) = crossbeam_channel::bounded(0);
        let _ = tx.send(FilePreviewJob {
            path: PathBuf::new(),
            result: Arc::new(std::sync::OnceLock::new()),
            ctx: egui::Context::default(),
            barrier: Some(done),
        });
        let _ = wait.recv();
    }
}

pub(crate) fn request_file_preview(ctx: &egui::Context, path: PathBuf) {
    request_file_preview_at(ctx, path, None);
}

pub(crate) fn request_file_preview_at(
    ctx: &egui::Context,
    path: PathBuf,
    anchor: Option<crate::browser::LineAnchor>,
) {
    let slot = Arc::new(std::sync::OnceLock::new());
    let state = FilePreviewState {
        path: path.clone(),
        anchor,
        pending_scroll_line: anchor.map(|a| a.start),
        body: FilePreviewBody::Loading(Arc::clone(&slot)),
    };
    ctx.data_mut(|data| {
        data.insert_temp(file_preview_id(), Some(state));
        // Reset explicit Preview/Source toggle whenever a new file or anchor is opened.
        let panel = file_preview_id().with(&path);
        data.remove::<bool>(panel.with("source"));
        data.remove::<String>(panel.with("browser_error"));
    });
    if let Some(tx) = file_preview_worker() {
        if tx
            .try_send(FilePreviewJob {
                path,
                result: Arc::clone(&slot),
                ctx: ctx.clone(),
                #[cfg(test)]
                barrier: None,
            })
            .is_err()
        {
            let _ = slot.set(FilePreviewContent::Error(
                "Could not start file preview loader".into(),
            ));
        }
    } else {
        let _ = slot.set(FilePreviewContent::Error(
            "Could not start file preview loader".into(),
        ));
    }
    ctx.request_repaint();
}

fn file_preview_id() -> egui::Id {
    egui::Id::unique("markdown_file_preview")
}

pub(crate) fn is_file_preview_open(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Option<FilePreviewState>>(file_preview_id())
            .is_some()
    })
}

#[cfg(test)]
pub(crate) fn file_preview_state_for_test(
    ctx: &egui::Context,
) -> Option<(PathBuf, Option<crate::browser::LineAnchor>)> {
    ctx.data(|data| {
        data.get_temp::<Option<FilePreviewState>>(file_preview_id())
            .flatten()
            .map(|state| (state.path, state.anchor))
    })
}

/// Shows the document or directory a link led to over the window, until it is closed.
pub(crate) fn show_file_preview(ctx: &egui::Context, p: &Palette, style: MdStyle) {
    const MAX_WIDTH: f32 = 960.0;
    /// Keeps the last row clear of the rounded corners.
    const BOTTOM: f32 = 12.0;
    let Some(mut state) = ctx
        .data_mut(|data| data.remove_temp::<Option<FilePreviewState>>(file_preview_id()))
        .flatten()
    else {
        return;
    };
    if let FilePreviewBody::Loading(ref slot) = state.body
        && let Some(loaded) = slot.get()
    {
        state.body = FilePreviewBody::Loaded(loaded.clone());
    }
    // Keys would still go to a text field behind the document.
    if ctx.text_edit_focused() {
        ctx.memory_mut(|m| m.stop_text_input());
    }
    let path = state.path.clone();
    let is_markdown = crate::browser::is_markdown_file_path(&path);
    let is_directory = matches!(
        state.body,
        FilePreviewBody::Loaded(FilePreviewContent::Directory { .. })
    );
    let panel = file_preview_id().with(&path);
    let mode_id = panel.with("source");
    let error_id = panel.with("browser_error");
    let default_source = !is_markdown || state.anchor.is_some();
    let mut source = if is_markdown {
        ctx.data(|data| data.get_temp::<bool>(mode_id))
            .unwrap_or(default_source)
    } else {
        true
    };
    let mut close = dialog_backdrop(ctx, p, panel);
    close |= !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if let Some(key) = ScrollKey::take(ctx) {
        key.set(ctx);
    }

    let mut navigate_to: Option<PathBuf> = None;
    let mut open_entry_in_app: Option<PathBuf> = None;

    let screen = ctx.viewport_rect();
    let margin = (screen.size().min_elem() * 0.05).clamp(12.0, 48.0);
    let size = vec2(
        (screen.width() - 2.0 * margin).min(MAX_WIDTH),
        screen.height() - 2.0 * margin,
    );
    let content = |ui: &mut Ui| {
        // The frame adds a 1 pt border on each side.
        ui.set_width((size.x - 2.0).floor());
        ui.set_height((size.y - 2.0 - BOTTOM).floor());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        sub_bar(ui, p, sub_bar_height(), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close |= IconButton::new(Icon::X, "Close")
                    .shortcut("Esc")
                    .show(ui, p)
                    .clicked();
                let tip = if is_directory {
                    "Open folder externally"
                } else if is_markdown {
                    "Open in browser"
                } else {
                    "Open externally"
                };
                if IconButton::new(Icon::ExternalLink, tip).show(ui, p).clicked() {
                    let url = crate::browser::path_to_file_url_no_io(&path);
                    let opened = crate::browser::open_external_url(&url);
                    ui.data_mut(|data| {
                        data.remove::<String>(error_id);
                        if let Err(error) = opened {
                            data.insert_temp(error_id, error);
                        }
                    });
                }
                if is_directory
                    && let Some(parent) = path.parent().filter(|parent| *parent != path.as_path())
                    && IconButton::new(Icon::ArrowLeft, "Parent folder")
                        .show(ui, p)
                        .clicked()
                {
                    navigate_to = Some(parent.to_path_buf());
                }
                if let FilePreviewBody::Loaded(FilePreviewContent::Text(document)) = &state.body {
                    let tip = if is_markdown { "Copy Markdown" } else { "Copy file" };
                    copy_button(ui, p, tip, &document.source);
                    if is_markdown
                        && let Some(picked) =
                            segmented_control(ui, p, &[(false, "Preview"), (true, "Source")], source)
                    {
                        source = picked;
                        ui.data_mut(|data| data.insert_temp(mode_id, source));
                    }
                }
                show_file_name(ui, p, &path, is_directory);
            });
        });
        if let Some(error) = ui.data(|data| data.get_temp::<String>(error_id)) {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 12,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    notice(ui, p, Icon::CircleAlert, Tone::Danger, &error);
                });
        }
        match &mut state.body {
            FilePreviewBody::Loading(_) => {
                let area = ui.available_rect_before_wrap();
                ui.allocate_rect(area, Sense::hover());
                let time = ui.input(|i| i.time);
                paint_spinner(ui.painter(), area.center(), 10.0, p.foreground_muted, time);
                ctx.request_repaint();
            }
            FilePreviewBody::Loaded(FilePreviewContent::Error(error)) => {
                empty_state(ui, p, Icon::CircleAlert, "No preview", error, None);
            }
            FilePreviewBody::Loaded(FilePreviewContent::Binary { bytes }) => {
                let detail = format!(
                    "{} · Binary file cannot be previewed as text",
                    crate::diff_cache::format_file_size(*bytes)
                );
                let action = TextButton::new(ButtonKind::Secondary, "Open externally")
                    .icon(Icon::ExternalLink);
                if empty_state(ui, p, Icon::File, "Binary file", &detail, Some(action)) {
                    let url = crate::browser::path_to_file_url_no_io(&path);
                    if let Err(error) = crate::browser::open_external_url(&url) {
                        ui.data_mut(|data| data.insert_temp(error_id, error));
                    }
                }
            }
            FilePreviewBody::Loaded(FilePreviewContent::Directory { entries, truncated }) => {
                if entries.is_empty() {
                    empty_state(ui, p, Icon::Folder, "Empty folder", "No files in this directory", None);
                    return;
                }
                let row_h = ui_row(30.0);
                let footer_h = if *truncated { ui_row(26.0) } else { 0.0 };
                let list_h = (ui.available_height() - footer_h).max(row_h);
                scroll_with_key(ui, list_h, true);
                egui::ScrollArea::vertical()
                    .id_salt(("dir_listing", &path))
                    .max_height(list_h)
                    .auto_shrink(false)
                    .show_rows(ui, row_h, entries.len(), |ui, row_range| {
                        ui.set_width(ui.available_width());
                        for entry in &entries[row_range] {
                            let width = ui.available_width();
                            let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    ui.is_enabled(),
                                    &entry.name,
                                )
                            });
                            if resp.hovered() {
                                ui.painter().rect_filled(rect, 0.0, hover_fill(p));
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            let cy = rect.center().y;
                            let icon_size = icon_px(16.0);
                            let icon_at = pos2(rect.left() + 18.0, cy);
                            if entry.is_dir {
                                paint_icon(ui, Icon::Folder, icon_at, icon_size, p.foreground_muted);
                            } else {
                                paint_file_icon(ui, FileIcon::for_name(&entry.name), icon_at, icon_size);
                            }
                            let size_galley = (!entry.is_dir).then(|| {
                                let size_text = crate::diff_cache::format_file_size(entry.bytes);
                                cached_no_wrap_galley(
                                    ui.painter(),
                                    &size_text,
                                    ui_font(Weight::Regular, 11.5),
                                    p.foreground_extra_muted,
                                )
                            });
                            let right_pad = match &size_galley {
                                Some(galley) => 16.0 + galley.size().x + 12.0,
                                None => 16.0,
                            };
                            let name_left = rect.left() + 18.0 + icon_size * 0.5 + 8.0;
                            let name_width = (rect.right() - right_pad - name_left).max(1.0);
                            paint_truncated_text(
                                ui.painter(),
                                name_left,
                                cy,
                                name_width,
                                &entry.name,
                                ui_font(Weight::Regular, 13.0),
                                p.foreground,
                            );
                            if let Some(galley) = size_galley {
                                let size_top = row_galley_top(ui.painter(), cy, &galley);
                                ui.painter().galley(
                                    pos2((rect.right() - 16.0 - galley.size().x).round(), size_top),
                                    galley,
                                    p.foreground_extra_muted,
                                );
                            }
                            if resp.clicked() {
                                if entry.is_dir {
                                    navigate_to = Some(entry.path.clone());
                                } else {
                                    open_entry_in_app = Some(entry.path.clone());
                                }
                            }
                        }
                    });
                if *truncated {
                    hairline(ui, p);
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), footer_h - 1.0),
                        Sense::hover(),
                    );
                    let msg = format!("Showing first {} items", entries.len());
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + 16.0,
                        rect.center().y,
                        (rect.width() - 32.0).max(1.0),
                        &msg,
                        ui_font(Weight::Regular, 11.5),
                        p.foreground_extra_muted,
                    );
                }
            }
            FilePreviewBody::Loaded(FilePreviewContent::Text(document)) => {
                if source && document.source.is_empty() && state.anchor.is_none() {
                    empty_state(ui, p, Icon::File, "Empty file", "This file has no content", None);
                } else if source {
                    let scroll_line = (!ui.is_sizing_pass())
                        .then(|| state.pending_scroll_line.take())
                        .flatten();
                    let highlight_range = state
                        .anchor
                        .map(|a| (a.start, a.end.unwrap_or(a.start)));
                    let path_str = path.to_string_lossy();
                    crate::ui::explorer::show_source_range(
                        ui,
                        p,
                        panel.with("source_view"),
                        &path_str,
                        &document.source,
                        style.code_font_size,
                        scroll_line,
                        highlight_range,
                    );
                } else if document.source.trim().is_empty() {
                    empty_state(ui, p, Icon::File, "Empty file", "This file has no content", None);
                } else {
                    scroll_with_key(ui, ui.available_height(), true);
                    let scroll = egui::ScrollArea::vertical()
                        .id_salt(("document", source))
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            let gutter = ((ui.available_width() - 680.0) / 2.0).clamp(16.0, 120.0);
                            egui::Frame::new()
                                .inner_margin(Margin::symmetric(gutter.round() as i8, 20))
                                .show(ui, |ui| {
                                    let cwd = path.parent().and_then(|parent| parent.to_str());
                                    document.render(ui, &p.on_card(), style, cwd);
                                });
                        });
                    // How far the reader is, on the rule under the bar.
                    let travel = scroll.content_size.y - scroll.inner_rect.height();
                    if travel > 1.0 {
                        let fraction = (scroll.state.clamped_offset().y / travel).clamp(0.0, 1.0);
                        let view = scroll.inner_rect;
                        let done = Rect::from_min_size(
                            view.left_top() - vec2(0.0, 1.0),
                            vec2(view.width() * fraction, 2.0),
                        );
                        ui.painter()
                            .with_clip_rect(ui.max_rect())
                            .rect_filled(done, 0.0, p.accent_bright);
                    }
                }
            }
        }
    };
    let pos = (screen.center() - size * 0.5).floor();
    let layer = egui::LayerId::new(egui::Order::Foreground, panel);
    // The viewport already gives the overlay its size, so it can paint on the opening frame.
    if egui::AreaState::load(ctx, panel).is_none_or(|state| state.size.is_none()) {
        ctx.memory_mut(|memory| {
            memory.areas_mut().set_state(
                layer,
                egui::AreaState {
                    pivot_pos: Some(pos),
                    size: Some(size),
                    ..egui::AreaState::default()
                },
            );
        });
    }
    egui::Area::new(panel)
        .order(layer.order)
        .fixed_pos(pos)
        .fade_in(false)
        .show(ctx, |ui| {
            let corner_r = if p.macos9 || p.win2k || p.nextstep {
                0
            } else if p.winxp {
                4
            } else {
                12
            };
            let shown = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.surface1.blend(p.border_accent)))
                .corner_radius(egui::CornerRadius::same(corner_r))
                .shadow(ui.visuals().window_shadow)
                .inner_margin(Margin {
                    bottom: BOTTOM as i8,
                    ..Margin::ZERO
                })
                .show(ui, content);
            if let Some(g) = p.glass {
                crate::ui::glass::paint_glass_overlay_chrome(
                    ui.painter(),
                    shown.response.rect,
                    f32::from(corner_r),
                    g,
                    0.92,
                );
            }
        });
    if let Some(next_dir) = navigate_to {
        request_file_preview(ctx, next_dir);
    } else if let Some(entry_path) = open_entry_in_app {
        if crate::browser::is_image_file_path(&entry_path)
            || crate::browser::is_browser_file_path(&entry_path)
        {
            crate::browser::open_local_file_in_app(ctx, entry_path, None);
        } else {
            request_file_preview(ctx, entry_path);
        }
    } else if !close {
        ctx.data_mut(|data| data.insert_temp(file_preview_id(), Some(state)));
    }
}

/// Paints filename followed by parent folder in remaining bar width.
fn show_file_name(ui: &Ui, p: &Palette, path: &std::path::Path, is_directory: bool) {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let folder = path.parent().map(home_relative).unwrap_or_default();
    let rect = ui.available_rect_before_wrap();
    let cy = rect.center().y;
    let icon_size = icon_px(16.0);
    if is_directory {
        paint_icon(ui, Icon::Folder, pos2(rect.left() + 12.0, cy), icon_size, p.foreground_muted);
    } else {
        paint_file_icon(ui, FileIcon::for_name(&name), pos2(rect.left() + 12.0, cy), icon_size);
    }
    let left = rect.left() + 12.0 + icon_size * 0.5 + 8.0;
    let width = (rect.right() - left - 12.0).max(0.0);
    let font = ui_font(Weight::Medium, 13.0);
    let shown = paint_truncated_text(ui.painter(), left, cy, width, &name, font, p.foreground);
    if width > shown + 40.0 {
        let room = width - shown - 8.0;
        let font = ui_font(Weight::Regular, 12.0);
        paint_truncated_text(
            ui.painter(),
            left + shown + 8.0,
            cy,
            room,
            &folder,
            font,
            p.foreground_extra_muted,
        );
    }
}

fn load_file_preview(path: &std::path::Path) -> FilePreviewContent {
    use std::io::Read as _;
    const MAX_BYTES: u64 = 2 * 1024 * 1024;
    const MAX_DIR_ENTRIES: usize = 500;
    let metadata = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) => return FilePreviewContent::Error(error_text(&err)),
    };
    if metadata.is_dir() {
        let read_dir = match std::fs::read_dir(path) {
            Ok(rd) => rd,
            Err(err) => return FilePreviewContent::Error(error_text(&err)),
        };
        let mut entries = Vec::new();
        let mut truncated = false;
        for entry in read_dir.flatten() {
            if entries.len() >= MAX_DIR_ENTRIES {
                truncated = true;
                break;
            }
            let entry_path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
            let bytes = meta.as_ref().map_or(0, std::fs::Metadata::len);
            entries.push(PreviewDirEntry {
                name,
                path: entry_path,
                is_dir,
                bytes,
            });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        return FilePreviewContent::Directory { entries, truncated };
    }
    if !metadata.is_file() {
        return FilePreviewContent::Error("The link does not lead to a file".into());
    }
    if metadata.len() > MAX_BYTES {
        return FilePreviewContent::Error(format!(
            "File is larger than 2 MiB ({})",
            crate::diff_cache::format_file_size(metadata.len())
        ));
    }
    let mut raw = Vec::new();
    if let Err(err) = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut raw))
    {
        return FilePreviewContent::Error(error_text(&err));
    }
    if raw.len() as u64 > MAX_BYTES {
        return FilePreviewContent::Error("File is larger than 2 MiB".into());
    }
    let sniff_len = raw.len().min(8 * 1024);
    if raw[..sniff_len].contains(&0) {
        return FilePreviewContent::Binary {
            bytes: metadata.len(),
        };
    }
    match String::from_utf8(raw) {
        Ok(text) => FilePreviewContent::Text(CachedMarkdown::from_text(text)),
        Err(_) => FilePreviewContent::Binary {
            bytes: metadata.len(),
        },
    }
}

/// Tracks a top-level column-0 unclosed fenced code block at the end of `source` so streamed
/// chunks that cannot close the fence append in O(delta) without re-running `pulldown_cmark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpenFence {
    fence_char: u8,
    trailing_newlines: usize,
    /// Trailing 1..=3 ASCII spaces on an incomplete final line, which `pulldown_cmark` defers
    /// until a non-space byte or newline arrives (since 0..=3 spaces may start a closing fence).
    pending_spaces: u8,
}

pub fn may_have_code_markup(text: &str) -> bool {
    text.contains('`') || text.contains("~~~")
}

const PREVIEW_SOURCE: usize = 4096;

/// The whole lines in the first `max` bytes of `text`, or those bytes when a line is longer.
fn first_lines(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let head = &text[..text.floor_char_boundary(max)];
    head.rfind('\n').map_or(head, |end| &head[..end])
}

/// Emitted when a user toggles an interactive task list checkbox in rendered Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskToggle {
    /// 0-based index of this task item among all task items in the document.
    pub task_index: usize,
    /// Checked state after toggling.
    pub checked: bool,
    /// Plain text of the task item.
    pub text: String,
}

static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

fn next_doc_id() -> u64 {
    NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed)
}

/// Logical offset length of an atomic image block (0 = before, 1 = inside, 2 = after).
const IMAGE_ATOM_LEN: usize = 2;

const MULTI_CLICK_DELAY_SECS: f64 = 0.5;
const MULTI_CLICK_DIST_PX: f32 = 6.0;
const SELECTION_MENU_MIN_WIDTH: f32 = 150.0;

/// Identifies one selectable text unit or atomic image inside a [`CachedMarkdown`] document.
/// Derived `Ord` follows top-to-bottom, left-to-right document reading order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct DocBlockKey {
    block: usize,
    row: usize,
    col: usize,
}

/// A place in a [`CachedMarkdown`] document: selectable block key plus byte offset
/// (or `0..=IMAGE_ATOM_LEN` for atomic image blocks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextPos {
    key: DocBlockKey,
    offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectUnit {
    Character,
    Word,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SelectGesture {
    unit: SelectUnit,
    origin: (TextPos, TextPos),
}

#[derive(Clone, Debug)]
struct ActiveDocSelection {
    doc_id: Id,
    content_rev: u64,
    anchor: TextPos,
    focus: TextPos,
    gesture: Option<SelectGesture>,
    /// True once a press moved, shifted, or multi-clicked (suppresses link open on release).
    dragged: bool,
    /// Cached plain text of the current non-empty selection.
    cached_text: Option<Arc<str>>,
    chat_agent: Option<String>,
    /// True until `TextSelectionSettled` is emitted after pointer release or shortcut.
    dirty_settled: bool,
}

impl ActiveDocSelection {
    fn ordered(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    fn is_non_empty(&self) -> bool {
        self.anchor != self.focus
    }

    fn is_dragging(&self) -> bool {
        self.gesture.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveMdContextMenu {
    doc_id: Id,
    popup_id: Id,
    anchor: Pos2,
}

#[derive(Default)]
struct ViewportMdSelection {
    active: Option<ActiveDocSelection>,
    menu: Option<ActiveMdContextMenu>,
    last_press: Option<(f64, Pos2, u8)>,
    claimed_press: bool,
    claimed_secondary: bool,
}

impl ViewportMdSelection {
    fn next_click_count(&mut self, time: f64, pos: Pos2) -> u8 {
        let count = match self.last_press {
            Some((prev_time, prev_pos, prev_count))
                if (time - prev_time) < MULTI_CLICK_DELAY_SECS
                    && prev_pos.distance_sq(pos) < MULTI_CLICK_DIST_PX * MULTI_CLICK_DIST_PX =>
            {
                match prev_count {
                    1 => 2,
                    2 => 3,
                    _ => 1,
                }
            }
            _ => 1,
        };
        self.last_press = Some((time, pos, count));
        count
    }
}

#[derive(Default)]
struct MdSelectionPlugin {
    viewports: HashMap<ViewportId, ViewportMdSelection>,
}

impl egui::Plugin for MdSelectionPlugin {
    fn debug_name(&self) -> &'static str {
        "MdSelectionPlugin"
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let vp = self.viewports.entry(ui.ctx().viewport_id()).or_default();
        vp.claimed_press = false;
        vp.claimed_secondary = false;
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let viewport_id = ctx.viewport_id();
        let Some(vp) = self.viewports.get_mut(&viewport_id) else {
            return;
        };

        let (escape, primary_pressed, primary_released) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.pointer.button_pressed(PointerButton::Primary),
                i.pointer.button_released(PointerButton::Primary),
            )
        });

        if escape {
            vp.active = None;
            if let Some(menu) = vp.menu.take() {
                egui::Popup::close_id(ctx, menu.popup_id);
            }
        } else if primary_pressed && !vp.claimed_press && !egui::Popup::is_any_open(ctx) {
            vp.active = None;
        }

        if primary_released
            && let Some(active) = &mut vp.active
        {
            active.gesture = None;
        }

        if vp.active.as_ref().is_some_and(ActiveDocSelection::is_dragging) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        if let Some(menu) = vp.menu
            && !egui::Popup::is_id_open(ctx, menu.popup_id)
        {
            vp.menu = None;
        }

        if vp.active.is_none() && vp.menu.is_none() && vp.last_press.is_none() {
            self.viewports.remove(&viewport_id);
        }
    }
}

/// True when any rendered Markdown document in the active viewport has a non-empty selection or is
/// currently drag-selecting.
pub(crate) fn has_active_selection(ctx: &egui::Context) -> bool {
    let Some(plugin) = ctx.plugin_opt::<MdSelectionPlugin>() else {
        return false;
    };
    let guard = plugin.lock();
    guard.viewports.get(&ctx.viewport_id()).is_some_and(|vp| {
        vp.active
            .as_ref()
            .is_some_and(|a| a.is_non_empty() || a.is_dragging())
    })
}

pub(crate) fn active_chat_selection(
    ctx: &egui::Context,
    is_visible: impl FnOnce(&str) -> bool,
) -> Option<Arc<str>> {
    let plugin = ctx.plugin_opt::<MdSelectionPlugin>()?;
    let guard = plugin.lock();
    let active = guard.viewports.get(&ctx.viewport_id())?.active.as_ref()?;
    let agent = active.chat_agent.as_deref()?;
    (active.is_non_empty() && is_visible(agent)).then(|| active.cached_text.clone()).flatten()
}

fn keyboard_copy_reservation_id(ctx: &egui::Context) -> Id {
    Id::unique(("markdown_keyboard_copy_reserved", ctx.viewport_id()))
}

pub(crate) fn reserve_keyboard_copy(ctx: &egui::Context) {
    let id = keyboard_copy_reservation_id(ctx);
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.insert_temp(id, pass));
}

fn keyboard_copy_requested(ctx: &egui::Context) -> bool {
    let copy_pressed = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, egui::Event::Copy)
                || matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::C,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command_only()
                )
        })
    });
    if !copy_pressed {
        return false;
    }

    let id = keyboard_copy_reservation_id(ctx);
    if ctx.data(|data| data.get_temp::<u64>(id)) == Some(ctx.cumulative_pass_nr()) {
        return false;
    }

    let Some(focused) = ctx.memory(|memory| memory.focused()) else {
        return true;
    };
    let Some(editor) = egui::TextEdit::load_state(ctx, focused) else {
        return true;
    };
    // A caret in the chat composer leaves Copy available to the transcript.
    focused == crate::ui::composer::composer_id()
        && editor.cursor.char_range().is_none_or(|range| range.is_empty())
}

struct DocSelectionInput {
    time: f64,
    pointer_pos: Option<Pos2>,
    primary_pressed: bool,
    primary_down: bool,
    secondary_clicked: bool,
    shift: bool,
    select_all_pressed: bool,
    holds_selection: bool,
    selection_dragged: bool,
    tracking: bool,
}

impl DocSelectionInput {
    fn read(ui: &Ui, doc_id: Id, content_rev: u64) -> Self {
        let ctx = ui.ctx();
        let text_edit_focused = ctx.text_edit_focused();
        let (
            time,
            pointer_pos,
            primary_pressed,
            primary_down,
            secondary_clicked,
            shift,
            select_all_pressed,
        ) = ui.input(|i| {
            let select_all = !text_edit_focused
                && i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        egui::Event::Key {
                            key: egui::Key::A,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.command && !modifiers.shift && !modifiers.alt
                    )
                });
            let shift = i.modifiers.shift
                || i.events.iter().any(|ev| {
                    matches!(
                        ev,
                        egui::Event::PointerButton {
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.shift
                    )
                });
            (
                i.time,
                i.pointer.interact_pos(),
                i.pointer.button_pressed(PointerButton::Primary),
                i.pointer.primary_down(),
                i.pointer.button_clicked(PointerButton::Secondary),
                shift,
                select_all,
            )
        });

        let plugin = ctx.plugin_or_default::<MdSelectionPlugin>();
        let mut guard = plugin.lock();
        let vp = guard.viewports.entry(ctx.viewport_id()).or_default();
        if vp
            .active
            .as_ref()
            .is_some_and(|a| a.doc_id == doc_id && a.content_rev != content_rev)
        {
            vp.active = None;
        }
        let holds_selection = vp
            .active
            .as_ref()
            .is_some_and(|a| a.doc_id == doc_id && a.content_rev == content_rev);
        let selection_dragged = holds_selection
            && vp.active.as_ref().is_some_and(|a| a.dragged);
        let menu_open_here = vp
            .menu
            .is_some_and(|m| m.doc_id == doc_id && egui::Popup::is_id_open(ctx, m.popup_id));
        let tracking = holds_selection || primary_pressed || secondary_clicked || menu_open_here;

        Self {
            time,
            pointer_pos,
            primary_pressed,
            primary_down,
            secondary_clicked,
            shift,
            select_all_pressed,
            holds_selection,
            selection_dragged,
            tracking,
        }
    }
}

fn spans_plain_text(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for span in spans {
        out.push_str(span.text());
    }
    out
}

fn spans_cow(spans: &[InlineSpan]) -> Cow<'_, str> {
    match spans {
        [] => Cow::Borrowed(""),
        [one] => Cow::Borrowed(one.text()),
        _ => Cow::Owned(spans_plain_text(spans)),
    }
}

fn image_label(alt: &str) -> &str {
    if alt.is_empty() { "[image]" } else { alt }
}

fn floor_char_boundary_str(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn byte_offset_from_char_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

fn char_index_from_byte_offset(text: &str, byte_offset: usize) -> usize {
    let clamped = floor_char_boundary_str(text, byte_offset);
    text[..clamped].chars().count()
}

fn block_plain_text(blocks: &[MdBlock], key: DocBlockKey) -> Option<Cow<'_, str>> {
    let block = blocks.get(key.block)?;
    match &block.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. } => Some(spans_cow(spans)),
        BlockKind::CodeBlock { lang, code } if !is_drawn(lang) => Some(Cow::Borrowed(code.as_str())),
        BlockKind::Table { rows, .. } => rows.get(key.row)?.get(key.col).map(|c| spans_cow(&c.spans)),
        BlockKind::Image { .. } | BlockKind::CodeBlock { .. } | BlockKind::Rule => None,
    }
}

fn block_selection_len(blocks: &[MdBlock], key: DocBlockKey) -> Option<usize> {
    let block = blocks.get(key.block)?;
    match &block.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. } => Some(spans.iter().map(|s| s.text().len()).sum()),
        BlockKind::CodeBlock { lang, code } if !is_drawn(lang) => Some(code.len()),
        BlockKind::Image { .. } => Some(IMAGE_ATOM_LEN),
        BlockKind::Table { rows, .. } => rows
            .get(key.row)?
            .get(key.col)
            .map(|c| c.spans.iter().map(|s| s.text().len()).sum()),
        BlockKind::CodeBlock { .. } | BlockKind::Rule => None,
    }
}

fn first_selectable_pos(blocks: &[MdBlock]) -> Option<TextPos> {
    for (idx, block) in blocks.iter().enumerate() {
        match &block.kind {
            BlockKind::Heading { .. }
            | BlockKind::Paragraph { .. }
            | BlockKind::ListItem { .. }
            | BlockKind::Image { .. } => {
                return Some(TextPos {
                    key: DocBlockKey { block: idx, row: 0, col: 0 },
                    offset: 0,
                });
            }
            BlockKind::CodeBlock { lang, .. } if !is_drawn(lang) => {
                return Some(TextPos {
                    key: DocBlockKey { block: idx, row: 0, col: 0 },
                    offset: 0,
                });
            }
            BlockKind::Table { rows, .. } => {
                for (r, row) in rows.iter().enumerate() {
                    if !row.is_empty() {
                        return Some(TextPos {
                            key: DocBlockKey { block: idx, row: r, col: 0 },
                            offset: 0,
                        });
                    }
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Rule => {}
        }
    }
    None
}

fn last_selectable_pos(blocks: &[MdBlock]) -> Option<TextPos> {
    for (idx, block) in blocks.iter().enumerate().rev() {
        match &block.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. } => {
                let offset = spans.iter().map(|s| s.text().len()).sum();
                return Some(TextPos {
                    key: DocBlockKey { block: idx, row: 0, col: 0 },
                    offset,
                });
            }
            BlockKind::CodeBlock { lang, code } if !is_drawn(lang) => {
                return Some(TextPos {
                    key: DocBlockKey { block: idx, row: 0, col: 0 },
                    offset: code.len(),
                });
            }
            BlockKind::Image { .. } => {
                return Some(TextPos {
                    key: DocBlockKey { block: idx, row: 0, col: 0 },
                    offset: IMAGE_ATOM_LEN,
                });
            }
            BlockKind::Table { rows, .. } => {
                for (r, row) in rows.iter().enumerate().rev() {
                    if let Some(last_col) = row.len().checked_sub(1) {
                        let offset = row[last_col].spans.iter().map(|s| s.text().len()).sum();
                        return Some(TextPos {
                            key: DocBlockKey { block: idx, row: r, col: last_col },
                            offset,
                        });
                    }
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Rule => {}
        }
    }
    None
}

fn snap_pos_for_atoms(blocks: &[MdBlock], mut start: TextPos, mut end: TextPos) -> (TextPos, TextPos) {
    if let Some(block) = blocks.get(start.key.block)
        && matches!(block.kind, BlockKind::Image { .. })
        && start.offset > 0
        && start.offset < IMAGE_ATOM_LEN
    {
        start.offset = 0;
    }
    if let Some(block) = blocks.get(end.key.block)
        && matches!(block.kind, BlockKind::Image { .. })
        && end.offset > 0
        && end.offset < IMAGE_ATOM_LEN
    {
        end.offset = IMAGE_ATOM_LEN;
    }
    (start, end)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectCharClass {
    Word,
    Space,
    Other,
}

fn select_char_class(ch: char) -> SelectCharClass {
    if ch.is_alphanumeric() || ch == '_' {
        SelectCharClass::Word
    } else if ch.is_whitespace() {
        SelectCharClass::Space
    } else {
        SelectCharClass::Other
    }
}

/// Returns the word (run of word chars, whitespace, or punctuation) around byte `offset` in `text`.
fn word_around(text: &str, offset: usize) -> Range<usize> {
    let offset = floor_char_boundary_str(text, offset);
    let next = text[offset..].chars().next();
    let prev = text[..offset].chars().next_back();
    let anchor = match (next, prev) {
        (Some(n), _) if select_char_class(n) != SelectCharClass::Space => Some((offset, n)),
        (_, Some(p)) if select_char_class(p) != SelectCharClass::Space => {
            Some((offset - p.len_utf8(), p))
        }
        (Some(n), _) => Some((offset, n)),
        (None, Some(p)) => Some((offset - p.len_utf8(), p)),
        (None, None) => None,
    };
    let Some((at, ch)) = anchor else {
        return offset..offset;
    };
    let class = select_char_class(ch);
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| select_char_class(c) == class)
        .last()
        .map_or(at, |(pos, _)| pos);
    let end = text[at..]
        .char_indices()
        .take_while(|&(_, c)| select_char_class(c) == class)
        .last()
        .map_or(at, |(pos, c)| at + pos + c.len_utf8());
    start..end
}

fn unit_range_in_doc(blocks: &[MdBlock], pos: TextPos, unit: SelectUnit) -> (TextPos, TextPos) {
    let Some(len) = block_selection_len(blocks, pos.key) else {
        return (pos, pos);
    };
    match unit {
        SelectUnit::Character => (pos, pos),
        SelectUnit::Block => (
            TextPos { key: pos.key, offset: 0 },
            TextPos { key: pos.key, offset: len },
        ),
        SelectUnit::Word => {
            if blocks
                .get(pos.key.block)
                .is_some_and(|b| matches!(b.kind, BlockKind::Image { .. }))
            {
                return (
                    TextPos { key: pos.key, offset: 0 },
                    TextPos { key: pos.key, offset: IMAGE_ATOM_LEN },
                );
            }
            let Some(text) = block_plain_text(blocks, pos.key) else {
                return (pos, pos);
            };
            let range = word_around(&text, pos.offset);
            (
                TextPos { key: pos.key, offset: range.start },
                TextPos { key: pos.key, offset: range.end },
            )
        }
    }
}

fn locate_in_visible(visible: &[VisibleBlock], point: Pos2) -> Option<TextPos> {
    let first = visible.first()?;
    let last = visible.last()?;
    let top = visible.iter().map(|b| b.hit_rect.top()).fold(f32::INFINITY, f32::min);
    let bottom = visible
        .iter()
        .map(|b| b.hit_rect.bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    if point.y < top {
        return Some(TextPos { key: first.key, offset: 0 });
    }
    if point.y >= bottom {
        return Some(TextPos { key: last.key, offset: last.len() });
    }
    let nearest = visible
        .iter()
        .map(|vb| (vb, vb.distance_sq(point)))
        .fold(None::<(&VisibleBlock, f32)>, |best, cand| match best {
            Some(best) if best.1 <= cand.1 => Some(best),
            _ => Some(cand),
        })
        .map(|(vb, _)| vb)?;

    let offset = match &nearest.content {
        VisibleContent::Image { rect } => {
            if point.y < rect.top() {
                0
            } else if point.y >= rect.bottom() {
                IMAGE_ATOM_LEN
            } else if point.x <= rect.left() + 2.0 {
                0
            } else if point.x >= rect.right() - 2.0 {
                IMAGE_ATOM_LEN
            } else {
                1
            }
        }
        VisibleContent::Text { galley, origin } => {
            let local = point - *origin;
            if local.y < 0.0 {
                0
            } else if local.y >= galley.size().y {
                galley.text().len()
            } else {
                let ccursor = galley.cursor_from_pos(local);
                byte_offset_from_char_index(galley.text(), ccursor.index.0)
            }
        }
    };
    Some(TextPos { key: nearest.key, offset })
}

fn extract_selected_text(blocks: &[MdBlock], start: TextPos, end: TextPos) -> String {
    if start >= end || blocks.is_empty() {
        return String::new();
    }
    let (start, end) = snap_pos_for_atoms(blocks, start, end);
    let mut out = String::new();
    let mut wrote_any = false;
    let first_block = start.key.block.min(blocks.len().saturating_sub(1));
    let last_block = end.key.block.min(blocks.len().saturating_sub(1));

    let mut push_piece = |key: DocBlockKey, piece: &str, block_len: usize, sep: &str| {
        let is_edge = key == start.key || key == end.key;
        if start.key != end.key && is_edge && piece.is_empty() && block_len > 0 {
            return;
        }
        if wrote_any {
            out.push_str(sep);
        }
        out.push_str(piece);
        wrote_any = true;
    };

    for idx in first_block..=last_block {
        let block = &blocks[idx];
        match &block.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. } => {
                let key = DocBlockKey { block: idx, row: 0, col: 0 };
                let text = spans_cow(spans);
                let from = if key == start.key {
                    floor_char_boundary_str(&text, start.offset)
                } else {
                    0
                };
                let to = if key == end.key {
                    floor_char_boundary_str(&text, end.offset)
                } else {
                    text.len()
                };
                if from <= to {
                    push_piece(key, &text[from..to], text.len(), "\n");
                }
            }
            BlockKind::CodeBlock { lang, code } if !is_drawn(lang) => {
                let key = DocBlockKey { block: idx, row: 0, col: 0 };
                let from = if key == start.key {
                    floor_char_boundary_str(code, start.offset)
                } else {
                    0
                };
                let to = if key == end.key {
                    floor_char_boundary_str(code, end.offset)
                } else {
                    code.len()
                };
                if from <= to {
                    push_piece(key, &code[from..to], code.len(), "\n");
                }
            }
            BlockKind::Image { alt, .. } => {
                let key = DocBlockKey { block: idx, row: 0, col: 0 };
                let from = if key == start.key { start.offset } else { 0 };
                let to = if key == end.key { end.offset } else { IMAGE_ATOM_LEN };
                let piece = if from < to { image_label(alt) } else { "" };
                push_piece(key, piece, IMAGE_ATOM_LEN, "\n");
            }
            BlockKind::Table { rows, .. } => {
                for (r, row) in rows.iter().enumerate() {
                    for (c, cell) in row.iter().enumerate() {
                        let key = DocBlockKey { block: idx, row: r, col: c };
                        if key < start.key || key > end.key {
                            continue;
                        }
                        let text = spans_cow(&cell.spans);
                        let from = if key == start.key {
                            floor_char_boundary_str(&text, start.offset)
                        } else {
                            0
                        };
                        let to = if key == end.key {
                            floor_char_boundary_str(&text, end.offset)
                        } else {
                            text.len()
                        };
                        if from <= to {
                            let sep = if c == 0 { "\n" } else { "\t" };
                            push_piece(key, &text[from..to], text.len(), sep);
                        }
                    }
                }
            }
            BlockKind::CodeBlock { .. } | BlockKind::Rule => {}
        }
    }
    out
}

fn selection_rects_for_galley(galley: &Galley, origin: Pos2, byte_range: Range<usize>) -> Vec<Rect> {
    if byte_range.start >= byte_range.end {
        return Vec::new();
    }
    let text = galley.text();
    let from_char = char_index_from_byte_offset(text, byte_range.start);
    let to_char = char_index_from_byte_offset(text, byte_range.end);
    if from_char >= to_char {
        return Vec::new();
    }

    let mut rects = Vec::new();
    let mut row_start = 0;
    for row in &galley.rows {
        let row_len = row.glyphs.len();
        let row_end = row_start + row_len + usize::from(row.ends_with_newline);
        if to_char > row_start && from_char < row_end {
            let local_from = from_char.saturating_sub(row_start).min(row_len);
            let local_to = to_char.saturating_sub(row_start).min(row_len);
            let includes_newline = row.ends_with_newline && to_char >= row_end;
            let min_x = row.pos.x + row.x_offset(egui::text::CharIndex(local_from));
            let mut max_x = row.pos.x + row.x_offset(egui::text::CharIndex(local_to));
            if includes_newline {
                max_x = max_x.max(row.pos.x + row.size.x + 6.0);
            }
            if max_x > min_x {
                rects.push(Rect::from_min_max(
                    pos2(origin.x + min_x, origin.y + row.min_y()),
                    pos2(origin.x + max_x, origin.y + row.max_y()),
                ));
            }
        }
        row_start = row_end;
    }
    rects
}

fn select_all_in_doc(vp: &mut ViewportMdSelection, doc_id: Id, content_rev: u64, blocks: &[MdBlock]) {
    let (Some(start), Some(end)) = (first_selectable_pos(blocks), last_selectable_pos(blocks)) else {
        vp.active = None;
        return;
    };
    vp.active = Some(ActiveDocSelection {
        doc_id,
        content_rev,
        anchor: start,
        focus: end,
        gesture: None,
        dragged: false,
        cached_text: None,
        chat_agent: None,
        dirty_settled: true,
    });
}

#[allow(clippy::too_many_arguments)]
fn finish_doc_selection(
    ui: &mut Ui,
    p: &Palette,
    doc_id: Id,
    content_rev: u64,
    blocks: &[MdBlock],
    doc_rect: Rect,
    input: &DocSelectionInput,
    doc_ctx: &DocRenderCtx<'_>,
) {
    let ctx = ui.ctx();
    let viewport_id = ctx.viewport_id();
    let plugin = ctx.plugin_or_default::<MdSelectionPlugin>();

    let pointer_in_doc = input.pointer_pos.is_some_and(|pos| {
        doc_rect.intersect(ui.clip_rect()).contains(pos)
            && ctx.layer_id_at(pos).is_none_or(|layer| layer == ui.layer_id())
    });

    if input.primary_pressed && pointer_in_doc {
        let in_image = input.pointer_pos.is_some_and(|pos| {
            doc_ctx.visible.iter().any(|vb| {
                matches!(vb.content, VisibleContent::Image { rect } if rect.contains(pos))
            })
        });
        let other_widget_pressed = doc_ctx.task_checkbox_pressed
            || (!in_image
                && ctx.interaction_snapshot(|s| {
                    let is_ours = |id: Id| doc_ctx.visible.iter().any(|vb| vb.widget_id == Some(id));
                    s.clicked.is_some_and(|id| !is_ours(id))
                        || s.dragged.is_some_and(|id| !is_ours(id))
                }));

        if !other_widget_pressed
            && let Some(pointer_pos) = input.pointer_pos
            && let Some(pos) = locate_in_visible(&doc_ctx.visible, pointer_pos)
        {
            let mut guard = plugin.lock();
            let vp = guard.viewports.entry(viewport_id).or_default();
            vp.claimed_press = true;
            if let Some(menu) = vp.menu.take() {
                egui::Popup::close_id(ctx, menu.popup_id);
            }
            let click_count = vp.next_click_count(input.time, pointer_pos);
            let unit = match click_count {
                0 | 1 => SelectUnit::Character,
                2 => SelectUnit::Word,
                _ => SelectUnit::Block,
            };
            if input.shift
                && let Some(active) = vp
                    .active
                    .as_mut()
                    .filter(|a| a.doc_id == doc_id && a.content_rev == content_rev)
            {
                let anchor = active.anchor;
                let reached = unit_range_in_doc(blocks, pos, unit);
                let focus = if reached.0 < anchor { reached.0 } else { reached.1 };
                active.focus = focus;
                active.gesture = Some(SelectGesture {
                    unit,
                    origin: (anchor, anchor),
                });
                active.dragged = true;
                active.cached_text = None;
                active.dirty_settled = true;
            } else {
                let origin = unit_range_in_doc(blocks, pos, unit);
                vp.active = Some(ActiveDocSelection {
                    doc_id,
                    content_rev,
                    anchor: origin.0,
                    focus: origin.1,
                    gesture: Some(SelectGesture { unit, origin }),
                    dragged: unit != SelectUnit::Character,
                    cached_text: None,
                    chat_agent: None,
                    dirty_settled: unit != SelectUnit::Character,
                });
            }
        }
    } else if input.primary_down
        && let Some(pointer_pos) = input.pointer_pos
    {
        let mut guard = plugin.lock();
        if let Some(vp) = guard.viewports.get_mut(&viewport_id)
            && let Some(active) = vp
                .active
                .as_mut()
                .filter(|a| a.doc_id == doc_id && a.content_rev == content_rev)
            && let Some(gesture) = active.gesture
            && let Some(pos) = locate_in_visible(&doc_ctx.visible, pointer_pos)
        {
            let reached = unit_range_in_doc(blocks, pos, gesture.unit);
            let (new_anchor, new_focus) = if reached.0 < gesture.origin.0 {
                (gesture.origin.1, reached.0)
            } else if reached.1 > gesture.origin.1 {
                (gesture.origin.0, reached.1)
            } else {
                (gesture.origin.0, gesture.origin.1)
            };
            if (new_anchor, new_focus) != (active.anchor, active.focus) {
                active.anchor = new_anchor;
                active.focus = new_focus;
                active.dragged = true;
                active.cached_text = None;
                active.dirty_settled = true;
            }
        }
    }

    if input.select_all_pressed && input.holds_selection {
        let consumed = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A));
        if consumed {
            let mut guard = plugin.lock();
            let vp = guard.viewports.entry(viewport_id).or_default();
            select_all_in_doc(vp, doc_id, content_rev, blocks);
        }
    }

    // Right-click Copy / Select All menu (preserving link_menu.rs when right-clicking a link).
    let mut menu_copy = false;
    let mut menu_select_all = false;
    if doc_ctx.link_menu_active {
        let mut guard = plugin.lock();
        if let Some(vp) = guard.viewports.get_mut(&viewport_id)
            && vp.menu.is_some_and(|m| m.doc_id == doc_id)
            && let Some(menu) = vp.menu.take()
        {
            egui::Popup::close_id(ctx, menu.popup_id);
        }
    } else {
        let (open_menu, menu_state, has_selection) = {
            let mut guard = plugin.lock();
            let vp = guard.viewports.entry(viewport_id).or_default();
            let open_now = input.secondary_clicked
                && pointer_in_doc
                && !doc_ctx.task_checkbox_pressed
                && !vp.claimed_secondary;
            let popup_id = doc_id.with("md_sel_ctx_menu");
            if open_now {
                vp.claimed_secondary = true;
                if let Some(prev) = vp.menu.take()
                    && prev.popup_id != popup_id
                {
                    egui::Popup::close_id(ctx, prev.popup_id);
                }
                let anchor = input.pointer_pos.unwrap_or_else(|| doc_rect.center());
                vp.menu = Some(ActiveMdContextMenu { doc_id, popup_id, anchor });
            }
            let menu_state = vp.menu.filter(|m| m.doc_id == doc_id);
            let has_selection = vp.active.as_ref().is_some_and(|a| {
                a.doc_id == doc_id && a.content_rev == content_rev && a.is_non_empty()
            });
            (open_now, menu_state, has_selection)
        };

        if let Some(menu) = menu_state
            && (open_menu || egui::Popup::is_id_open(ctx, menu.popup_id))
        {
            let doc_has_content = first_selectable_pos(blocks).is_some();
            let anchor_resp = ui.interact(doc_rect, doc_id.with("md_menu_anchor"), Sense::hover());
            egui::Popup::menu(&anchor_resp)
                .id(menu.popup_id)
                .open_memory(if open_menu {
                    Some(egui::SetOpenCommand::Bool(true))
                } else {
                    None
                })
                .at_position(menu.anchor)
                .show(|ui| {
                    ui.set_min_width(SELECTION_MENU_MIN_WIDTH);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let copy = MenuRow {
                        icon: Some(Icon::Copy),
                        label: "Copy",
                        shortcut: "Ctrl+C",
                        ..Default::default()
                    };
                    if ui
                        .add_enabled_ui(has_selection, |ui| menu_row(ui, p, copy))
                        .inner
                        .clicked()
                    {
                        menu_copy = true;
                    }
                    let select_all = MenuRow {
                        icon: Some(Icon::ListChecks),
                        label: "Select All",
                        shortcut: "Ctrl+A",
                        ..Default::default()
                    };
                    if ui
                        .add_enabled_ui(doc_has_content, |ui| menu_row(ui, p, select_all))
                        .inner
                        .clicked()
                    {
                        menu_select_all = true;
                    }
                });
        }
    }

    if menu_select_all {
        let mut guard = plugin.lock();
        let vp = guard.viewports.entry(viewport_id).or_default();
        select_all_in_doc(vp, doc_id, content_rev, blocks);
    }

    // Extract text once when dirty, handle Copy / TextSelectionSettled, and read range to paint.
    let mut text_to_copy: Option<Arc<str>> = None;
    let mut settled_to_emit: Option<String> = None;
    let paint_range = {
        let mut guard = plugin.lock();
        if let Some(vp) = guard.viewports.get_mut(&viewport_id)
            && let Some(active) = vp
                .active
                .as_mut()
                .filter(|a| a.doc_id == doc_id && a.content_rev == content_rev)
            && active.is_non_empty()
        {
            let (start, end) = active.ordered();
            let (snapped_start, snapped_end) = snap_pos_for_atoms(blocks, start, end);
            if active.cached_text.is_none() {
                let text = extract_selected_text(blocks, snapped_start, snapped_end);
                active.cached_text = Some(Arc::<str>::from(text.as_str()));
            }
            if (menu_copy || keyboard_copy_requested(ctx))
                && let Some(text) = active.cached_text.clone()
                && !text.is_empty()
            {
                text_to_copy = Some(text);
            }
            if active.dirty_settled && !input.primary_down {
                active.dirty_settled = false;
                if let Some(text) = active.cached_text.as_deref()
                    && !text.is_empty()
                {
                    settled_to_emit = Some(text.to_owned());
                }
            }
            Some((snapped_start, snapped_end))
        } else {
            None
        }
    };

    if let Some(text) = text_to_copy {
        write_clipboard_text(ctx, &text);
    }
    if let Some(text) = settled_to_emit {
        ctx.send_cmd(egui::OutputCommand::TextSelectionSettled(text));
    }

    if let Some((start, end)) = paint_range {
        paint_doc_highlights(p, &doc_ctx.visible, start, end);
    }
}

fn paint_doc_highlights(p: &Palette, visible: &[VisibleBlock], start: TextPos, end: TextPos) {
    let fill = p.text_selection_fill();
    let text_r = CornerRadius::same(if p.win2k || p.nextstep { 0 } else { 2 });
    let image_r = CornerRadius::same(if p.win2k || p.nextstep { 0 } else { 6 });
    let image_stroke = if p.high_contrast { 2.0 } else { 1.5 };
    // What is painted over the content. The fill of the High Contrast themes would hide it.
    let over = |rect: Rect| {
        if p.high_contrast {
            Shape::rect_stroke(rect, text_r, Stroke::new(2.0, p.accent_bright), StrokeKind::Inside)
        } else {
            Shape::rect_filled(rect, text_r, fill)
        }
    };
    for vb in visible {
        if vb.key < start.key || vb.key > end.key {
            continue;
        }
        let from = if vb.key == start.key { start.offset } else { 0 };
        let to = if vb.key == end.key { end.offset } else { vb.len() };
        if from >= to {
            continue;
        }
        match &vb.content {
            VisibleContent::Image { rect } => {
                if let Some(slot) = vb.overlay_slot {
                    let shapes = vec![
                        if p.high_contrast {
                            Shape::Noop
                        } else {
                            Shape::rect_filled(*rect, image_r, fill)
                        },
                        Shape::rect_stroke(
                            *rect,
                            image_r,
                            Stroke::new(image_stroke, p.accent_bright),
                            StrokeKind::Inside,
                        ),
                    ];
                    vb.painter.set(slot, Shape::Vec(shapes));
                }
            }
            VisibleContent::Text { galley, origin } => {
                if let Some(slot) = vb.highlight_slot {
                    let rects = selection_rects_for_galley(galley, *origin, from..to);
                    if !rects.is_empty() {
                        let shapes = rects
                            .into_iter()
                            .map(|r| Shape::rect_filled(r, text_r, fill))
                            .collect();
                        vb.painter.set(slot, Shape::Vec(shapes));
                    }
                }
                if let Some(slot) = vb.overlay_slot {
                    let mut overlays = Vec::new();
                    for section in &galley.job.sections {
                        if section.format.background == Color32::TRANSPARENT {
                            continue;
                        }
                        let sub_from = from.max(section.byte_range.start.0);
                        let sub_to = to.min(section.byte_range.end.0);
                        if sub_from < sub_to {
                            for r in selection_rects_for_galley(galley, *origin, sub_from..sub_to) {
                                overlays.push(over(r));
                            }
                        }
                    }
                    if !overlays.is_empty() {
                        vb.painter.set(slot, Shape::Vec(overlays));
                    }
                }
            }
        }
    }
}

enum VisibleContent {
    Text { galley: Arc<Galley>, origin: Pos2 },
    Image { rect: Rect },
}

struct VisibleBlock {
    key: DocBlockKey,
    hit_rect: Rect,
    content: VisibleContent,
    highlight_slot: Option<ShapeIdx>,
    overlay_slot: Option<ShapeIdx>,
    painter: egui::Painter,
    widget_id: Option<Id>,
}

impl VisibleBlock {
    fn len(&self) -> usize {
        match &self.content {
            VisibleContent::Text { galley, .. } => galley.text().len(),
            VisibleContent::Image { .. } => IMAGE_ATOM_LEN,
        }
    }

    fn distance_sq(&self, point: Pos2) -> f32 {
        let outside = |v: f32, min: f32, max: f32| (min - v).max(v - max).max(0.0);
        let dx = outside(point.x, self.hit_rect.left(), self.hit_rect.right());
        let dy = outside(point.y, self.hit_rect.top(), self.hit_rect.bottom());
        dx * dx + dy * dy
    }
}

struct DocRenderCtx<'a> {
    doc_id: Id,
    tracking: bool,
    selection_dragged: bool,
    visible: Vec<VisibleBlock>,
    link_menu_active: bool,
    task_checkbox_pressed: bool,
    task_counter: usize,
    on_task_toggle: Option<&'a mut dyn FnMut(TaskToggle)>,
    toggled_tasks: Vec<(usize, bool)>,
}

/// Pre-parsed markdown with per-block `LayoutJob` and `Galley` caching and height culling.
#[derive(Clone, Debug)]
pub struct CachedMarkdown {
    pub source: String,
    blocks: Vec<MdBlock>,
    parsed_len: usize,
    settled: Settled,
    open_fence: Option<OpenFence>,
    doc_id: u64,
    content_rev: u64,
    task_overrides: HashMap<usize, bool>,
    incoming_since: Option<f64>,
}

impl Default for CachedMarkdown {
    fn default() -> Self {
        Self {
            source: String::new(),
            blocks: Vec::new(),
            parsed_len: 0,
            settled: Settled::default(),
            open_fence: None,
            doc_id: next_doc_id(),
            content_rev: 0,
            task_overrides: HashMap::new(),
            incoming_since: None,
        }
    }
}

/// Byte and block counts for a prefix that survives appends.
///
/// A closed top-level [CommonMark](https://spec.commonmark.org/0.31.2/#phase-1-block-structure)
/// block stays closed once the next block's opening lines are complete. Reference
/// definitions can change earlier blocks and require re-parsing the whole document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Settled {
    len: usize,
    blocks: usize,
}

impl CachedMarkdown {
    pub fn from_text(text: String) -> Self {
        let Parsed { blocks, settled, open_fence, .. } = parse_markdown(&text);
        Self {
            blocks,
            parsed_len: text.len(),
            source: text,
            settled,
            open_fence,
            doc_id: next_doc_id(),
            content_rev: 0,
            task_overrides: HashMap::new(),
            incoming_since: None,
        }
    }

    pub fn append(&mut self, delta: &str) {
        self.source.push_str(delta);
    }

    pub(crate) fn fade_new_reply(&mut self) {
        let now = crate::motion::now();
        for block in &mut self.blocks {
            block.note_incoming(0, Some(now));
        }
    }

    pub(crate) fn append_incoming(&mut self, delta: &str, fade: bool) {
        if fade && !delta.is_empty() {
            self.incoming_since = Some(crate::motion::now());
        }
        self.append(delta);
    }

    /// True if this document contains any standalone inline image blocks.
    pub fn has_image_blocks(&self) -> bool {
        if self.parsed_len == self.source.len() {
            self.blocks.iter().any(|b| matches!(b.kind, BlockKind::Image { .. }))
        } else {
            self.source.contains("![")
        }
    }

    /// Number of standalone inline image blocks in this document.
    pub fn image_block_count(&self) -> usize {
        if self.parsed_len == self.source.len() {
            self.blocks.iter().filter(|b| matches!(b.kind, BlockKind::Image { .. })).count()
        } else {
            self.source.matches("![").count()
        }
    }

    /// Sources of parsed standalone inline image blocks in this document.
    pub fn image_sources(&self) -> impl Iterator<Item = &str> {
        self.blocks.iter().filter_map(|b| match &b.kind {
            BlockKind::Image { src, .. } => Some(src.as_str()),
            _ => None,
        })
    }

    pub(crate) fn parsed_tail_image_sources(&self, blocks: usize) -> Option<impl Iterator<Item = &str>> {
        (self.parsed_len == self.source.len()).then(|| {
            self.blocks.iter().rev().take(blocks).filter_map(|block| match &block.kind {
                BlockKind::Image { src, .. } => Some(src.as_str()),
                _ => None,
            })
        })
    }

    /// Adds a block parsed from another format. The document must not have markdown source.
    pub fn push_block(&mut self, kind: BlockKind, quoted: bool) {
        let indent = if matches!(kind, BlockKind::ListItem { .. }) {
            LIST_INDENT_EMS
        } else {
            0.0
        };
        self.blocks.push(MdBlock::new(kind, indent, quoted));
        self.content_rev = self.content_rev.wrapping_add(1);
    }

    /// Returns the checked state of the `task_index`-th task list item, if present.
    pub fn task_checked(&self, task_index: usize) -> Option<bool> {
        let mut seen = 0;
        for block in &self.blocks {
            if let BlockKind::ListItem { marker: ListMarker::Task(done), .. } = block.kind {
                if seen == task_index {
                    return Some(done);
                }
                seen += 1;
            }
        }
        None
    }

    /// Associates the current selection with its chat and returns its text.
    pub(crate) fn active_selection_text(&self, ui: &Ui, chat_agent: &str) -> Option<Arc<str>> {
        let doc_id = ui.scope_id().with(("md_doc", self.doc_id));
        let plugin = ui.ctx().plugin_opt::<MdSelectionPlugin>()?;
        let mut guard = plugin.lock();
        let active = guard.viewports.get_mut(&ui.ctx().viewport_id())?.active.as_mut()?;
        if active.doc_id != doc_id || active.content_rev != self.content_rev || !active.is_non_empty() {
            return None;
        }
        if active.chat_agent.as_deref() != Some(chat_agent) {
            active.chat_agent = Some(chat_agent.to_owned());
        }
        active.cached_text.clone()
    }

    fn apply_task_overrides(&mut self) {
        if self.task_overrides.is_empty() {
            return;
        }
        let mut task_idx = 0;
        for block in &mut self.blocks {
            if let BlockKind::ListItem { marker: ListMarker::Task(done), .. } = &mut block.kind {
                if let Some(&override_done) = self.task_overrides.get(&task_idx)
                    && *done != override_done
                {
                    *done = override_done;
                    block.cache.job = None;
                    block.cache.galley = None;
                }
                task_idx += 1;
            }
        }
    }

    /// The prose at the start without its markup, code, tables and images, cut at `max_chars`.
    pub fn excerpt(&self, max_chars: usize) -> String {
        let parsed;
        let blocks = if self.parsed_len == self.source.len() {
            &self.blocks
        } else {
            parsed = parse_markdown(&self.source).blocks;
            &parsed
        };
        let mut out = String::new();
        for block in blocks {
            let Some((mark, spans)) = block.prose() else {
                continue;
            };
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(mark);
            out.extend(spans.iter().map(InlineSpan::text));
            if let Some((end, _)) = out.char_indices().nth(max_chars) {
                out.truncate(end);
                out.truncate(out.trim_end().len());
                out.push('…');
                break;
            }
        }
        out
    }

    /// The prose at the start on one line with its inline styles, cut at `max_chars`. Leaves out a
    /// paragraph that only introduces a block, unless it is all there is. Reads at most
    /// [`PREVIEW_SOURCE`] bytes of a message that grew since it was parsed.
    pub fn preview_spans(&self, max_chars: usize) -> Vec<InlineSpan> {
        self.preview(max_chars, false)
    }

    /// Like [`Self::preview_spans`], with each block on a line of its own and a name in the place of
    /// code, tables and images.
    pub fn preview_lines(&self, max_chars: usize) -> Vec<InlineSpan> {
        self.preview(max_chars, true)
    }

    fn preview(&self, max_chars: usize, in_lines: bool) -> Vec<InlineSpan> {
        let parsed;
        let blocks = if self.parsed_len == self.source.len() {
            &self.blocks
        } else {
            parsed = parse_markdown(first_lines(&self.source, PREVIEW_SOURCE)).blocks;
            &parsed
        };
        let introduces = |i: usize| blocks[i].ends_in_colon() && blocks.get(i + 1).is_some_and(|next| next.stand_in().is_some());
        let skips = !in_lines && (0..blocks.len()).any(|i| blocks[i].prose().is_some() && !introduces(i));
        let mut out = Vec::new();
        let mut left = max_chars;
        let mut after_space = true;
        for (i, block) in blocks.iter().enumerate() {
            let stand_in;
            let (mark, spans) = match block.prose() {
                Some(_) if skips && introduces(i) => continue,
                Some(prose) => prose,
                None => {
                    let Some(name) = block.stand_in().filter(|_| in_lines) else {
                        continue;
                    };
                    stand_in = [InlineSpan::Italic(name.to_owned())];
                    ("", stand_in.as_slice())
                }
            };
            if in_lines && !out.is_empty() {
                out.push(InlineSpan::Text("\n".to_owned()));
                after_space = true;
            }
            let mark = InlineSpan::Text(format!(" {mark}"));
            for span in std::iter::once(&mark).chain(spans) {
                let mut text = String::new();
                for ch in span.text().chars() {
                    let is_space = ch.is_whitespace();
                    if is_space && after_space {
                        continue;
                    }
                    if left == 0 {
                        text.truncate(text.trim_end().len());
                        text.push('…');
                        out.push(span.restyle(text));
                        return out;
                    }
                    text.push(if is_space { ' ' } else { ch });
                    after_space = is_space;
                    left -= 1;
                }
                if !text.is_empty() {
                    out.push(span.restyle(text));
                }
            }
        }
        out
    }

    /// How often `needle`, folded by [`find::fold`], is in the text as it reads.
    pub fn count_matches(&mut self, needle: &[char]) -> usize {
        let mut scratch = String::new();
        self.count_matches_with(needle, &mut scratch)
    }

    /// Like [`Self::count_matches`], reusing `scratch` across blocks and rows to avoid allocations.
    pub fn count_matches_with(&mut self, needle: &[char], scratch: &mut String) -> usize {
        self.ensure_parsed();
        self.blocks
            .iter()
            .map(|block| block.count_matches_with(needle, scratch))
            .sum()
    }

    /// Each body row of a top-level pipe table is a single line. Give the parser the original
    /// header and separator for column handling, then only the unfinished line and new rows.
    fn extend_table(&mut self, incoming: Option<f64>) -> bool {
        let Some((block, after)) = self.blocks[self.settled.blocks..].split_first_mut() else { return false };
        let BlockKind::Table { alignments, has_header: true, rows } = &mut block.kind else { return false };
        let table = &self.source[self.settled.len..];
        let old = &self.source[self.settled.len..self.parsed_len];
        if block.quoted || block.indent != 0.0 || !old.starts_with('|') || table.contains('\r') {
            return false;
        }
        let mut lines = old.match_indices('\n');
        let Some((end, _)) = lines.nth(1) else { return false };
        let Some((last, _)) = lines.next_back() else { return false };
        let header = &old[..=end];
        let start = last + 1;
        let tail = &table[start..];
        // A lone pipe and trailing spaces form a paragraph until the first cell arrives.
        // Keep showing that paragraph, but exclude it from the table's row count.
        let valid_end = |after: &[MdBlock], text: &str| match after {
            [] => true,
            [MdBlock { kind: BlockKind::Paragraph { .. }, .. }] => {
                text.rsplit('\n').next().is_some_and(|line| line.trim_end_matches([' ', '\t']) == "|")
            }
            _ => false,
        };
        if !valid_end(after, old) {
            return false;
        }
        let had_pipe = !after.is_empty();
        // An extra line could be a blank or a reference definition.
        // The prefix includes one separator line that doesn't produce a row.
        let keep = rows.len() - usize::from(!had_pipe && !old.ends_with('\n'));
        if keep <= 1 || memchr::memchr_iter(b'\n', &old.as_bytes()[..start]).count() != keep + 1 {
            return false;
        }
        let mut count = 0;
        for line in tail.split_terminator('\n') {
            if !line.starts_with('|') {
                return false;
            }
            count += 1;
        }
        // Stay below pulldown-cmark's per-table limit on autogenerated empty cells.
        if (keep + count).saturating_mul(alignments.len()) >= 1 << 18 {
            return false;
        }
        let mut parsed = parse_markdown(&[header, tail].concat());
        let Some((next, rest)) = parsed.blocks.split_first_mut() else { return false };
        let BlockKind::Table { alignments: new_alignments, rows: new, .. } = &mut next.kind else { return false };
        if parsed.has_definitions || alignments != new_alignments || !valid_end(rest, tail)
            || new.len() + rest.len() != count + 1
        {
            return false;
        }
        reuse_table_cells(&mut new[1..], &mut rows[keep..], incoming);
        rows.truncate(keep);
        rows.extend(new.drain(1..));
        if let Some(cache) = &mut block.table_cache {
            debug_assert!(cache.measured_rows <= keep);
            cache.appended = true;
            cache.row_heights.truncate(keep);
        }
        if had_pipe && rest.is_empty() {
            self.blocks.pop();
        } else if !had_pipe && let Some(pipe) = rest.first_mut() {
            pipe.note_incoming(0, incoming);
            self.blocks.extend(parsed.blocks.into_iter().skip(1));
        }
        true
    }

    fn ensure_parsed(&mut self) {
        if self.parsed_len != self.source.len() {
            let incoming = self.incoming_since.take().filter(|&since| {
                crate::motion::zen_motion() && crate::motion::now() - since < crate::motion::ZEN_TEXT_FADE
            });
            // Fast path: appending into an unclosed top-level fenced code block when no touched
            // line can close the fence.
            if let Some(mut fence) = self.open_fence
                && let Some(last_block) = self.blocks.last_mut()
                && let BlockKind::CodeBlock { code, .. } = &mut last_block.kind
                && !self.source[self.parsed_len..].contains('\r')
                && !lines_may_close_fence(&self.source, self.parsed_len, fence.fence_char)
            {
                let previous = incoming.map_or(0, |_| code.chars().count());
                let delta = &self.source[self.parsed_len..];
                if let Some(last_nl) = delta.rfind('\n') {
                    let tail = &delta[last_nl + 1..];
                    let (effective, next_pending) =
                        if !tail.is_empty() && tail.len() <= 3 && tail.bytes().all(|b| b == b' ') {
                            (&delta[..=last_nl], tail.len() as u8)
                        } else {
                            (delta, 0)
                        };
                    let new_trailing = effective.bytes().rev().take_while(|&b| b == b'\n').count();
                    if new_trailing == effective.len() && fence.pending_spaces == 0 {
                        fence.trailing_newlines += new_trailing;
                    } else {
                        for _ in 0..fence.trailing_newlines {
                            code.push('\n');
                        }
                        for _ in 0..fence.pending_spaces {
                            code.push(' ');
                        }
                        code.push_str(&effective[..effective.len() - new_trailing]);
                        fence.trailing_newlines = new_trailing;
                    }
                    fence.pending_spaces = next_pending;
                } else {
                    let at_line_start = fence.trailing_newlines > 0 || code.is_empty();
                    if at_line_start
                        && delta.bytes().all(|b| b == b' ')
                        && usize::from(fence.pending_spaces) + delta.len() <= 3
                    {
                        fence.pending_spaces += delta.len() as u8;
                    } else {
                        for _ in 0..fence.trailing_newlines {
                            code.push('\n');
                        }
                        for _ in 0..fence.pending_spaces {
                            code.push(' ');
                        }
                        code.push_str(delta);
                        fence.trailing_newlines = 0;
                        fence.pending_spaces = 0;
                    }
                }
                last_block.note_incoming(previous, incoming);
                last_block.cache.grows = true;
                self.open_fence = Some(fence);
                self.parsed_len = self.source.len();
                self.content_rev = self.content_rev.wrapping_add(1);
                return;
            }
            if self.extend_table(incoming) {
                self.parsed_len = self.source.len();
                self.content_rev = self.content_rev.wrapping_add(1);
                return;
            }
            let mut kept = self.settled;
            let mut parsed = parse_markdown(&self.source[kept.len..]);
            if parsed.has_definitions && kept.len > 0 {
                kept = Settled::default();
                parsed = parse_markdown(&self.source);
            }
            let old_blocks = self.blocks.split_off(kept.blocks);
            let last = parsed.blocks.len().saturating_sub(1);
            let mut old_blocks = old_blocks.into_iter();
            for (i, block) in parsed.blocks.iter_mut().enumerate() {
                let Some(mut old) = old_blocks.next() else {
                    block.note_incoming(0, incoming);
                    continue;
                };
                let previous = incoming.map_or(0, |_| old.text_chars());
                block.incoming = old.incoming;
                if !matches!(old.kind, BlockKind::Table { .. }) || !matches!(block.kind, BlockKind::Table { .. }) {
                    block.note_incoming(previous, incoming);
                }
                block.height = old.height;
                if let (BlockKind::Table { rows: new_rows, .. }, BlockKind::Table { rows: old_rows, .. }) =
                    (&mut block.kind, &mut old.kind)
                {
                    reuse_table_cells(new_rows, old_rows, incoming);
                }
                if block.indent == old.indent
                    && block.quoted == old.quoted
                    && block_kind_eq(&block.kind, &old.kind)
                {
                    block.cache = old.cache;
                    if i < last {
                        block.cache.grows = false;
                        block.cache.lines = None;
                    }
                } else if i == last
                    && let (
                        BlockKind::CodeBlock { lang: new_lang, .. },
                        BlockKind::CodeBlock { lang: old_lang, .. },
                    ) = (&block.kind, &old.kind)
                    && new_lang == old_lang
                {
                    block.cache.grow_from(old.cache);
                }
            }
            self.blocks.append(&mut parsed.blocks);
            self.parsed_len = self.source.len();
            self.open_fence = parsed.open_fence;
            self.settled = Settled {
                len: kept.len + parsed.settled.len,
                blocks: kept.blocks + parsed.settled.blocks,
            };
            self.content_rev = self.content_rev.wrapping_add(1);
            self.apply_task_overrides();
        }
    }

    pub(crate) fn single_paragraph_galley(
        &mut self,
        ui: &Ui,
        p: &Palette,
        size: f32,
        max_width: f32,
    ) -> Option<Arc<Galley>> {
        self.ensure_parsed();
        let [block] = self.blocks.as_mut_slice() else {
            return None;
        };
        if block.quoted || block.indent != 0.0 {
            return None;
        }
        let BlockKind::Paragraph { spans } = &block.kind else {
            return None;
        };
        Some(block.cache.get_or_build_galley(ui, p, size, max_width, || {
            build_inline_job(spans, p, size, Weight::Regular, p.foreground)
        }))
    }

    pub(crate) fn render_single_paragraph(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        galley: Arc<Galley>,
        cwd: Option<&str>,
    ) {
        if !matches!(self.blocks.as_slice(), [MdBlock { kind: BlockKind::Paragraph { .. }, .. }]) {
            return;
        }
        ui.ctx().plugin_or_default::<MdSelectionPlugin>();
        let doc_id = ui.scope_id().with(("md_doc", self.doc_id));
        let doc_top = ui.cursor().top();
        let origin_x = ui.cursor().left();
        let width = ui.available_width();
        let input = DocSelectionInput::read(ui, doc_id, self.content_rev);
        let mut doc_ctx = DocRenderCtx {
            doc_id,
            tracking: input.tracking,
            selection_dragged: input.selection_dragged,
            visible: Vec::new(),
            link_menu_active: false,
            task_checkbox_pressed: false,
            task_counter: 0,
            on_task_toggle: None,
            toggled_tasks: Vec::new(),
        };
        if let [MdBlock { kind: BlockKind::Paragraph { spans }, .. }] = self.blocks.as_slice() {
            let key = DocBlockKey { block: 0, row: 0, col: 0 };
            doc_inline_text(ui, p, galley, spans, cwd, &mut doc_ctx, key, Some(width), None);
        }
        if doc_ctx.tracking {
            let doc_rect = Rect::from_min_max(pos2(origin_x, doc_top), pos2(origin_x + width, ui.cursor().top()));
            finish_doc_selection(ui, p, doc_id, self.content_rev, &self.blocks, doc_rect, &input, &doc_ctx);
        }
    }

    pub fn render(&mut self, ui: &mut Ui, p: &Palette, style: MdStyle, cwd: Option<&str>) {
        self.render_with_task_toggle(ui, p, style, cwd, None);
    }

    /// Renders Markdown with document-level cross-block selection and interactive task checkboxes.
    /// When provided, `on_task_toggle` is invoked each time a task checkbox is clicked.
    pub fn render_with_task_toggle(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        style: MdStyle,
        cwd: Option<&str>,
        on_task_toggle: Option<&mut dyn FnMut(TaskToggle)>,
    ) {
        self.render_with_images(ui, p, style, cwd, on_task_toggle, None);
    }

    pub(crate) fn render_with_images(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        style: MdStyle,
        cwd: Option<&str>,
        on_task_toggle: Option<&mut dyn FnMut(TaskToggle)>,
        images: Option<crate::media::DaemonImages<'_>>,
    ) {
        const QUOTE_INSET: f32 = 16.0;
        self.ensure_parsed();
        ui.ctx().plugin_or_default::<MdSelectionPlugin>();
        ui.spacing_mut().item_spacing.y = 0.0;
        let doc_id = ui.scope_id().with(("md_doc", self.doc_id));
        let input = DocSelectionInput::read(ui, doc_id, self.content_rev);
        let mut doc_ctx = DocRenderCtx {
            doc_id,
            tracking: input.tracking,
            selection_dragged: input.selection_dragged,
            visible: Vec::new(),
            link_menu_active: false,
            task_checkbox_pressed: false,
            task_counter: 0,
            on_task_toggle,
            toggled_tasks: Vec::new(),
        };
        let clip = ui.clip_rect();
        let origin_x = ui.cursor().left();
        let doc_top = ui.cursor().top();
        let width = ui.available_width();
        // Quote blocks share one left bar, drawn at the end of the quote.
        let mut quote_top: Option<f32> = None;
        let mut prev_gap: Option<(BlockGapKind, f32)> = None;
        let mut skipped_space = 0.0;
        for (idx, block) in self.blocks.iter_mut().enumerate() {
            let bottom = ui.cursor().top() + skipped_space;
            if !block.quoted
                && let Some(top) = quote_top.take()
            {
                paint_quote_bar(ui, p, origin_x, top, bottom);
            }
            let cur_gap = (BlockGapKind::of(&block.kind), block.indent);
            if let Some(prev) = prev_gap {
                skipped_space += gap_between_kinds(prev, cur_gap);
            }
            prev_gap = Some(cur_gap);
            let top = ui.cursor().top() + skipped_space;
            if block.quoted && quote_top.is_none() {
                quote_top = Some(top);
            }
            if block.height > 0.0
                && (top + block.height < clip.top() - 240.0 || top > clip.bottom() + 240.0)
            {
                if matches!(block.kind, BlockKind::ListItem { marker: ListMarker::Task(_), .. }) {
                    doc_ctx.task_counter += 1;
                }
                let area = Rect::from_min_size(pos2(origin_x, top), vec2(width, block.height));
                find::skip(area, |needle| block.count_matches(needle));
                skipped_space += block.height;
                continue;
            }
            if skipped_space > 0.0 {
                ui.add_space(std::mem::take(&mut skipped_space));
            }
            let mut left = (block.indent * style.font_size).round();
            if matches!(block.kind, BlockKind::ListItem { marker: ListMarker::Task(_), .. }) {
                left = left.max(21.0);
            }
            if block.quoted {
                left += QUOTE_INSET;
            }
            let block_style = MdStyle {
                muted: style.muted || block.quoted,
                ..style
            };
            if left > 0.0 {
                let rect = Rect::from_min_size(
                    pos2(origin_x + left, top),
                    vec2((width - left).max(60.0), f32::INFINITY),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| block.render(ui, p, idx, block_style, cwd, images, &mut doc_ctx),
                );
            } else {
                block.render(ui, p, idx, block_style, cwd, images, &mut doc_ctx);
            }
            block.height = (ui.cursor().top() - top).max(1.0);
        }
        if skipped_space > 0.0 {
            ui.add_space(skipped_space);
        }
        if let Some(top) = quote_top {
            paint_quote_bar(ui, p, origin_x, top, ui.cursor().top());
        }
        for (task_idx, checked) in &doc_ctx.toggled_tasks {
            self.task_overrides.insert(*task_idx, *checked);
        }
        if doc_ctx.tracking {
            let doc_rect = Rect::from_min_max(pos2(origin_x, doc_top), pos2(origin_x + width, ui.cursor().top()));
            finish_doc_selection(ui, p, doc_id, self.content_rev, &self.blocks, doc_rect, &input, &doc_ctx);
        }
    }
}

fn paint_quote_bar(ui: &Ui, p: &Palette, x: f32, top: f32, bottom: f32) {
    let x = x.round();
    let bar = Rect::from_min_max(pos2(x, top.round()), pos2(x + 3.0, bottom.round()));
    if ui.is_rect_visible(bar) {
        let radius = if p.win2k || p.nextstep { 0 } else { 2 };
        ui.painter().rect_filled(bar, CornerRadius::same(radius), p.border_accent);
    }
}

impl MdBlock {
    fn new(kind: BlockKind, indent: f32, quoted: bool) -> Self {
        Self {
            kind,
            indent,
            quoted,
            cache: CachedJob::default(),
            table_cache: None,
            incoming: None,
            height: 0.0,
        }
    }

    fn text_chars(&self) -> usize {
        match &self.kind {
            BlockKind::CodeBlock { code, .. } => code.chars().count(),
            _ => self.prose().map_or(0, |(_, spans)| span_chars(spans)),
        }
    }

    fn note_incoming(&mut self, previous: usize, since: Option<f64>) {
        let Some(since) = since else { return };
        if let BlockKind::Table { rows, .. } = &mut self.kind {
            for cell in rows.iter_mut().flatten() {
                cell.note_incoming(0, since);
            }
        } else if previous < self.text_chars() {
            self.incoming.get_or_insert_with(Default::default).push(previous, since);
        }
    }

    /// The mark before a block of prose and its text, or `None` for code, tables and images.
    fn prose(&self) -> Option<(&'static str, &[InlineSpan])> {
        match &self.kind {
            BlockKind::Heading { spans, .. } | BlockKind::Paragraph { spans } => Some(("", spans)),
            BlockKind::ListItem { spans, .. } => Some(("• ", spans)),
            _ => None,
        }
    }

    /// What a preview shows for a block without prose.
    fn stand_in(&self) -> Option<&'static str> {
        match &self.kind {
            BlockKind::CodeBlock { lang, .. } if is_drawn(lang) => Some("Diagram"),
            BlockKind::CodeBlock { .. } => Some("Code"),
            BlockKind::Table { .. } => Some("Table"),
            BlockKind::Image { .. } => Some("Image"),
            _ => None,
        }
    }

    fn ends_in_colon(&self) -> bool {
        let BlockKind::Paragraph { spans } = &self.kind else {
            return false;
        };
        let last = spans.iter().rev().map(|span| span.text().trim_end()).find(|text| !text.is_empty());
        last.is_some_and(|text| text.ends_with(':'))
    }

    /// The matches that [`find::mark`] gets to see when the block is drawn.
    fn count_matches(&self, needle: &[char]) -> usize {
        let mut scratch = String::new();
        self.count_matches_with(needle, &mut scratch)
    }

    fn count_matches_with(&self, needle: &[char], scratch: &mut String) -> usize {
        let mut in_spans = |spans: &[InlineSpan]| match spans {
            [] => 0,
            [span] => find::count(span.text(), needle),
            _ => {
                scratch.clear();
                for span in spans {
                    scratch.push_str(span.text());
                }
                find::count(scratch, needle)
            }
        };
        match &self.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. } => in_spans(spans),
            BlockKind::CodeBlock { lang, code } if !is_drawn(lang) => find::count(code, needle),
            BlockKind::Table { rows, .. } => {
                rows.iter().flatten().map(|cell| in_spans(&cell.spans)).sum()
            }
            BlockKind::CodeBlock { .. } | BlockKind::Image { .. } | BlockKind::Rule => 0,
        }
    }

    fn render(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        idx: usize,
        style: MdStyle,
        cwd: Option<&str>,
        images: Option<crate::media::DaemonImages<'_>>,
        doc_ctx: &mut DocRenderCtx<'_>,
    ) {
        let cache = &mut self.cache;
        let incoming = IncomingText::active(&mut self.incoming);
        let size = style.font_size;
        let color = if style.muted {
            p.foreground_muted
        } else {
            p.foreground
        };
        let key = DocBlockKey { block: idx, row: 0, col: 0 };
        match &mut self.kind {
            BlockKind::Heading { level, spans } => {
                let scale = [1.6, 1.4, 1.2, 1.1, 1.0, 1.0][usize::from(level.saturating_sub(1).min(5))];
                let size = (size * scale).round();
                let color = if *level == 6 {
                    p.foreground_muted
                } else {
                    color
                };
                let width = ui.available_width();
                let galley = cache.get_or_build_galley_colored(ui, p, size, color, width, || {
                    build_inline_job(spans, p, size, Weight::SemiBold, color)
                });
                doc_inline_text(ui, p, galley, spans, cwd, doc_ctx, key, Some(width), incoming);
            }
            BlockKind::Paragraph { spans } => {
                let width = ui.available_width();
                let galley = cache.get_or_build_galley_colored(ui, p, size, color, width, || {
                    build_inline_job(spans, p, size, Weight::Regular, color)
                });
                doc_inline_text(ui, p, galley, spans, cwd, doc_ctx, key, Some(width), incoming);
            }
            BlockKind::Image { alt, src } => {
                let top = ui.cursor().left_top();
                let width = ui.available_width();
                crate::media::show_inline_image(ui, alt, src, cwd, p, width, images);
                let bottom = ui.cursor().top();
                if bottom > top.y && doc_ctx.tracking {
                    let rect = Rect::from_min_max(top, pos2(top.x + width, bottom));
                    let overlay_slot = ui.painter().add(Shape::Noop);
                    doc_ctx.visible.push(VisibleBlock {
                        key,
                        hit_rect: rect.intersect(ui.clip_rect()),
                        content: VisibleContent::Image { rect },
                        highlight_slot: None,
                        overlay_slot: Some(overlay_slot),
                        painter: ui.painter().clone(),
                        widget_id: None,
                    });
                }
            }
            BlockKind::CodeBlock { lang, code } if lang.eq_ignore_ascii_case("svg") => {
                crate::media::show_inline_svg(ui, ("md_svg", idx), code, p, style.code_font_size);
            }
            BlockKind::CodeBlock { lang, code }
                if lang.eq_ignore_ascii_case("mermaid") || lang.eq_ignore_ascii_case("mmd") =>
            {
                crate::mermaid::show_mermaid_viewer(
                    ui,
                    ("md_mermaid", idx),
                    code,
                    None,
                    p,
                    style.code_font_size,
                );
            }
            BlockKind::CodeBlock { lang, code }
                if lang.eq_ignore_ascii_case("html") || lang.eq_ignore_ascii_case("htm") =>
            {
                crate::media::show_html_viewer(
                    ui,
                    ("md_html", idx),
                    code,
                    None,
                    p,
                    style.code_font_size,
                );
            }
            BlockKind::CodeBlock { lang, code } => {
                let title = if lang.is_empty() { "text" } else { lang.as_str() };
                titled_block(
                    ui,
                    p,
                    title,
                    |ui| copy_button(ui, p, "Copy code", code),
                    |ui| {
                        let size = style.code_font_size;
                        let galley = cache.code_galley(ui, p, size, lang, code);
                        let min_h = line_height(size, 1.45);
                        doc_code_area(ui, ("code_block", idx), galley, min_h, p, doc_ctx, key, incoming);
                    },
                );
            }
            BlockKind::ListItem {
                depth,
                marker,
                spans,
                ..
            } => {
                let width = ui.available_width();
                let pos = ui.cursor().left_top();
                if let ListMarker::Task(done) = marker {
                    let task_index = doc_ctx.task_counter;
                    doc_ctx.task_counter += 1;
                    let row_height = cache
                        .galley_key
                        .filter(|k| k.layout.font_size_bits == size.to_bits())
                        .and_then(|_| cache.galley.as_ref())
                        .and_then(|g| g.rows.first())
                        .map_or_else(|| line_height(size, 1.4), |row| row.size.y);
                    let (toggled, pressed_or_down) = paint_interactive_task_checkbox(
                        ui,
                        p,
                        doc_ctx.doc_id,
                        idx,
                        *done,
                        pos,
                        row_height,
                        spans,
                    );
                    if pressed_or_down {
                        doc_ctx.task_checkbox_pressed = true;
                    }
                    if toggled {
                        *done = !*done;
                        cache.job = None;
                        cache.galley = None;
                        doc_ctx.toggled_tasks.push((task_index, *done));
                        if let Some(cb) = doc_ctx.on_task_toggle.as_deref_mut() {
                            cb(TaskToggle {
                                task_index,
                                checked: *done,
                                text: spans_plain_text(spans),
                            });
                        }
                        ui.ctx().request_repaint();
                    }
                    let color = if *done { p.foreground_muted } else { color };
                    let galley = cache.get_or_build_galley_colored(ui, p, size, color, width, || {
                        build_inline_job(spans, p, size, Weight::Regular, color)
                    });
                    doc_inline_text(ui, p, galley, spans, cwd, doc_ctx, key, Some(width), incoming);
                } else {
                    let galley = cache.get_or_build_galley_colored(ui, p, size, color, width, || {
                        build_inline_job(spans, p, size, Weight::Regular, color)
                    });
                    let first_row = galley.rows.first().map_or(size, |row| row.size.y);
                    paint_list_marker(ui, p, *marker, *depth, pos, first_row, size);
                    doc_inline_text(ui, p, galley, spans, cwd, doc_ctx, key, Some(width), incoming);
                }
            }
            BlockKind::Table {
                alignments,
                has_header,
                rows,
            } => {
                let size = (style.font_size - 1.0).max(8.0);
                let tc = self.table_cache.get_or_insert_with(Default::default);
                render_table(ui, idx, alignments, *has_header, rows, tc, p, size, color, cwd, doc_ctx);
            }
            BlockKind::Rule => hairline(ui, p),
        }
    }
}

/// Whether code in this language shows as a picture or a page.
fn is_drawn(lang: &str) -> bool {
    ["svg", "mermaid", "mmd", "html", "htm"].iter().any(|drawn| lang.eq_ignore_ascii_case(drawn))
}

/// Paints an interactive task checkbox left of the item's first row and returns
/// `(toggled, pressed_or_down)`.
#[allow(clippy::too_many_arguments)]
fn paint_interactive_task_checkbox(
    ui: &Ui,
    p: &Palette,
    doc_id: Id,
    block_idx: usize,
    done: bool,
    pos: Pos2,
    row_height: f32,
    spans: &[InlineSpan],
) -> (bool, bool) {
    let side = 14.0;
    let min = pos2(pos.x - side - 5.0, pos.y + (row_height - side) * 0.5);
    let rect = Rect::from_min_size(min.round(), vec2(side, side));
    let hit_rect = Rect::from_min_max(
        pos2(rect.left() - 2.0, rect.top() - 3.0),
        pos2((rect.right() + 3.0).min(pos.x - 1.0), rect.bottom() + 3.0),
    );
    let id = doc_id.with(("md_task_checkbox", block_idx));
    let resp = ui
        .interact(hit_rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let toggled = resp.clicked();
    let visual_done = if toggled { !done } else { done };
    let hovered = resp.hovered();
    let focused = resp.has_focus();
    let down = resp.is_pointer_button_down_on();
    let painter = ui.painter();

    if p.win2k {
        let box_rect = Rect::from_min_size(rect.min, vec2(13.0, 13.0));
        let fill = if down { win2k::FACE } else { win2k::WINDOW };
        win2k::paint_bevel(painter, box_rect, fill, win2k::Edge::Sunken);
        if visual_done {
            win2k::paint_glyph(painter, win2k::Glyph::Tick, box_rect.center(), p.foreground);
        }
        if focused {
            win2k::paint_focus(painter, box_rect.expand(2.0), p.foreground);
        }
    } else if p.macos9 {
        crate::macos9::choice(painter, rect.center(), visual_done, false, hovered || focused, down);
    } else if p.nextstep {
        crate::nextstep::choice(painter, rect.center(), visual_done, false, hovered || focused, down);
    } else if p.winxp {
        winxp::paint_checkbox(painter, rect.center(), visual_done, hovered || focused, down);
    } else {
        if visual_done {
            painter.rect_filled(rect, CornerRadius::same(3), p.accent);
            paint_icon(ui, Icon::Check, rect.center(), 12.0, p.on_accent(p.accent));
            if hovered {
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, p.hover_border()),
                    StrokeKind::Inside,
                );
            }
        } else {
            if hovered || focused {
                painter.rect_filled(rect, CornerRadius::same(3), hover_fill(p));
            }
            let border = if hovered || focused {
                p.hover_border()
            } else {
                p.foreground_extra_muted
            };
            painter.rect_stroke(rect, CornerRadius::same(3), Stroke::new(1.0, border), StrokeKind::Inside);
        }
        if focused {
            let focus_w = if p.high_contrast { crate::high_contrast::FOCUS_WIDTH } else { 1.5 };
            painter.rect_stroke(
                rect.expand(2.0),
                CornerRadius::same(5),
                Stroke::new(focus_w, p.border_focus),
                StrokeKind::Outside,
            );
        }
    }

    resp.widget_info(|| {
        let label = spans_plain_text(spans);
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), visual_done, label)
    });

    (toggled, toggled || down)
}

/// Paints list marker left of item's first row at `pos`.
fn paint_list_marker(
    ui: &Ui,
    p: &Palette,
    marker: ListMarker,
    depth: u8,
    pos: egui::Pos2,
    row_height: f32,
    size: f32,
) {
    let painter = ui.painter();
    // Lowercase glyphs sit below row midpoint.
    let center = pos2(pos.x - (size * 0.8).round(), pos.y + row_height * 0.5 + 0.5);
    match marker {
        ListMarker::Bullet => {
            let radius = size / 6.0;
            if depth % 2 == 1 {
                painter.circle_filled(center, radius, p.foreground_muted);
            } else {
                painter.circle_stroke(
                    center,
                    radius - 0.25,
                    Stroke::new(1.0, p.foreground_muted),
                );
            }
        }
        ListMarker::Number(n) => {
            let label = format!("{n}.");
            let galley = cached_no_wrap_galley(
                painter,
                &label,
                Weight::Regular.font_id(size),
                p.foreground_muted,
            );
            let x = (pos.x - (size * 0.4).round() - galley.size().x).round();
            let y = (pos.y + (row_height - galley.size().y) * 0.5).round();
            painter.galley(pos2(x, y), galley, p.foreground_muted);
        }
        ListMarker::Task(_) => {}
    }
}

fn select_sense(ui: &Ui) -> Sense {
    let mut sense = if ui.input(|i| !i.has_touch_screen()) {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    sense -= Sense::FOCUSABLE;
    sense
}

#[derive(Clone, Debug, Default)]
struct IncomingText {
    batches: Vec<(usize, f64)>,
}

fn span_chars(spans: &[InlineSpan]) -> usize {
    spans.iter().map(|span| span.text().chars().count()).sum()
}

impl TableCell {
    fn note_incoming(&mut self, previous: usize, since: f64) {
        if previous < span_chars(&self.spans) {
            self.incoming.get_or_insert_with(Default::default).push(previous, since);
        }
    }
}

impl IncomingText {
    fn active(slot: &mut Option<Box<Self>>) -> Option<&Self> {
        if slot.as_mut().is_some_and(|incoming| {
            !crate::motion::zen_motion() || !incoming.retain_active(crate::motion::now())
        }) {
            *slot = None;
        }
        slot.as_deref()
    }

    fn push(&mut self, from: usize, since: f64) {
        self.retain_active(since);
        // Reparsing can shorten the displayed text when Markdown punctuation closes.
        // Coalesce arrivals within one visual step so a burst cannot grow this list unbounded.
        while self.batches.last().is_some_and(|&(start, _)| start >= from) {
            self.batches.pop();
        }
        if self.batches.last().is_none_or(|&(_, start)| since - start >= 1.0 / 60.0) {
            self.batches.push((from, since));
        }
    }

    fn retain_active(&mut self, now: f64) -> bool {
        let expired = self.batches.partition_point(|&(_, since)| now - since >= crate::motion::ZEN_TEXT_FADE);
        self.batches.drain(..expired);
        !self.batches.is_empty()
    }
}

fn paint_incoming_text(
    ui: &Ui,
    origin: Pos2,
    galley: &Arc<Galley>,
    fallback: Color32,
    incoming: Option<&IncomingText>,
) {
    let painter = ui.painter();
    let Some(incoming) = incoming else {
        painter.galley(origin, Arc::clone(galley), fallback);
        return;
    };
    let now = crate::motion::now();
    let mut first = 0;
    let mut painted = None;
    for (index, row) in galley.rows.iter().enumerate() {
        let end = first + row.glyphs.len();
        let count = incoming.batches.partition_point(|&(start, _)| start < end);
        if count > 0 && painter.clip_rect().intersects(row.rect().translate(origin.to_vec2())) {
            let rows = &mut painted.get_or_insert_with(|| (**galley).clone()).rows;
            let visuals = &mut Arc::make_mut(&mut rows[index].row).visuals;
            let first_batch = incoming.batches.partition_point(|&(start, _)| start <= first).saturating_sub(1);
            for (i, &(start, since)) in incoming.batches[..count].iter().enumerate().skip(first_batch) {
                let from = start.saturating_sub(first);
                let to = incoming.batches.get(i + 1).map_or(end, |&(start, _)| end.min(start)) - first;
                let opacity = crate::motion::incoming_text_opacity(now - since, true, true);
                for glyph in &row.glyphs[from..to] {
                    if glyph.uv_rect.is_nothing() {
                        continue;
                    }
                    let at = glyph.first_vertex as usize;
                    for vertex in &mut visuals.mesh.vertices[at..at + 4] {
                        let color = if vertex.color == Color32::PLACEHOLDER { fallback } else { vertex.color };
                        vertex.color = color.gamma_multiply(opacity);
                    }
                }
            }
        }
        first = end + usize::from(row.ends_with_newline);
    }
    if let Some(painted) = painted {
        crate::render_cache::mark_transition();
        ui.ctx().request_repaint();
        painter.galley(origin, Arc::new(painted), fallback);
    } else {
        painter.galley(origin, Arc::clone(galley), fallback);
    }
}

/// Shows text participating in document-level selection, with clickable links and previews.
/// Links to files are relative to `cwd`.
#[allow(clippy::too_many_arguments)]
fn doc_inline_text(
    ui: &mut Ui,
    p: &Palette,
    galley: Arc<Galley>,
    spans: &[InlineSpan],
    cwd: Option<&str>,
    doc_ctx: &mut DocRenderCtx<'_>,
    key: DocBlockKey,
    column_width: Option<f32>,
    incoming: Option<&IncomingText>,
) {
    let highlight_slot = doc_ctx.tracking.then(|| ui.painter().add(Shape::Noop));
    let find_slot = find::slot(ui);
    let sense = select_sense(ui);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text()));
    if ui.is_rect_visible(rect) {
        paint_incoming_text(ui, rect.min, &galley, p.foreground, incoming);
    }
    let has_code_bg = galley
        .job
        .sections
        .iter()
        .any(|s| s.format.background != Color32::TRANSPARENT);
    let overlay_slot = (doc_ctx.tracking && has_code_bg).then(|| ui.painter().add(Shape::Noop));
    find::mark(ui, find_slot, rect.min, &galley);

    if doc_ctx.tracking {
        let hit_rect = match column_width {
            Some(col_w) => Rect::from_min_max(
                rect.min,
                pos2((rect.min.x + col_w).max(rect.max.x), rect.max.y),
            ),
            None => rect,
        }
        .intersect(ui.clip_rect());
        doc_ctx.visible.push(VisibleBlock {
            key,
            hit_rect,
            content: VisibleContent::Text {
                galley: Arc::clone(&galley),
                origin: rect.min,
            },
            highlight_slot,
            overlay_slot,
            painter: ui.painter().clone(),
            widget_id: Some(resp.id),
        });
    }

    let has_lines =
        |s: &InlineSpan| matches!(s, InlineSpan::Link { .. } | InlineSpan::Strikethrough(_));
    if !spans.iter().any(has_lines) {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        return;
    }
    crate::pane::scrub(resp.interact_rect);
    let origin = resp.rect.min.to_vec2();
    let pointer = resp
        .hover_pos()
        .or_else(|| resp.secondary_clicked().then(|| resp.interact_pointer_pos()).flatten())
        .map(|pointer| pointer - origin);
    let hit = pointer.and_then(|pointer| char_at(&galley, pointer));
    let line = |part: Rect, y: f32, color: Color32, width: f32| {
        let part = part.translate(origin);
        let y = (y + origin.y).round() + 0.5;
        ui.painter()
            .hline(part.x_range(), y, Stroke::new(width, color));
    };
    let mut start = 0;
    let mut target = None;
    for (span_idx, span) in spans.iter().enumerate() {
        let range = start..start + span.text().chars().count();
        start = range.end;
        match span {
            InlineSpan::Strikethrough(_) => {
                let size = galley
                    .job
                    .sections
                    .get(span_idx)
                    .or_else(|| galley.job.sections.first())
                    .map_or(0.0, |s| s.format.font_id.size);
                for (part, baseline) in row_parts(&galley, range) {
                    // Half the height of a lowercase letter.
                    line(part, baseline - size * 0.27 - 0.5, p.foreground_muted, 1.0);
                }
            }
            InlineSpan::Link { url, .. } => {
                let hot = !doc_ctx.selection_dragged && hit.is_some_and(|hit| range.contains(&hit));
                let color = if hot {
                    p.accent_text()
                } else if p.underlines_links() {
                    if p.high_contrast || p.win2k {
                        p.accent_text()
                    } else {
                        p.foreground_extra_muted
                    }
                } else {
                    continue;
                };
                let thickness = if hot && p.high_contrast { 2.0 } else { 1.0 };
                for (part, baseline) in row_parts(&galley, range) {
                    line(part, baseline + 2.0, color, thickness);
                    if hot && pointer.is_some_and(|pointer| part.y_range().contains(pointer.y)) {
                        target = Some((span_idx, part.translate(origin), url.as_str()));
                    }
                }
            }
            _ => {}
        }
    }
    let menu_active = crate::ui::link_menu::show_inline_link_context_menu(
        ui,
        &resp,
        p,
        spans,
        target.map(|(span_idx, _, url)| (span_idx, url)),
        cwd,
    );
    if menu_active {
        doc_ctx.link_menu_active = true;
    }
    let Some((_, part, url)) = target else {
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        return;
    };
    if menu_active {
        return;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    if resp.clicked() && !doc_ctx.selection_dragged {
        let external = ui.input(|input| input.modifiers.command || input.modifiers.ctrl);
        if let Err(err) = crate::browser::open_link(ui.ctx(), url, cwd, external) {
            log::warn!("failed to open markdown link {url}: {err}");
            if crate::browser::is_file_url(url) {
                crate::browser::request_toast(
                    ui.ctx(),
                    crate::toast::Toast::failed("Could not open the file").detail(err),
                );
            } else if crate::browser::is_safe_external_url(url) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
    }
    // A tooltip is placed by `interact_rect`.
    let link = Response {
        rect: part,
        interact_rect: part,
        ..resp
    };
    crate::ui::link_card::link_tooltip(link, p, url, cwd);
}

/// Galley-relative bounds and baseline of `range` on each row. Bounds span the row height but exclude the
/// wrap space.
pub fn row_parts(galley: &Galley, range: Range<usize>) -> impl Iterator<Item = (Rect, f32)> {
    RowCursor::new(galley).parts(range)
}

/// Find supplies ranges in text order. Keep the first possible row across matches.
pub(crate) struct RowCursor<'a> {
    galley: &'a Galley,
    row: usize,
    first: usize,
}

impl<'a> RowCursor<'a> {
    pub fn new(galley: &'a Galley) -> Self {
        Self { galley, row: 0, first: 0 }
    }

    pub fn parts(&mut self, range: Range<usize>) -> impl Iterator<Item = (Rect, f32)> + use<'a> {
        debug_assert!(range.start >= self.first);
        while let Some(row) = self.galley.rows.get(self.row) {
            let next = self.first + row.char_count_including_newline().0;
            if next > range.start {
                break;
            }
            self.first = next;
            self.row += 1;
        }
        self.galley.rows[self.row..].iter().scan(self.first, move |next, row| {
            if *next >= range.end {
                return None;
            }
            let first = *next;
            *next += row.char_count_including_newline().0;
            Some((first, row))
        }).filter_map(move |(first, row)| {
            let from = range.start.saturating_sub(first);
            let to = range.end.saturating_sub(first).min(row.glyphs.len());
            let part = row.glyphs.get(from..to)?;
            let end = part.iter().rfind(|g| !g.chr.is_whitespace())?;
            let x = part.first()?.pos.x..=end.max_x();
            let area = Rect::from_x_y_ranges(x, 0.0..=row.size.y);
            Some((area.translate(row.pos.to_vec2()), row.pos.y + end.pos.y))
        })
    }
}

/// The index of the character drawn at `pos`, relative to the galley.
fn char_at(galley: &Galley, pos: egui::Pos2) -> Option<usize> {
    let mut index = 0;
    for row in &galley.rows {
        if row.rect().y_range().contains(pos.y) {
            let x = pos.x - row.pos.x;
            return row
                .glyphs
                .iter()
                .position(|g| (g.pos.x..g.max_x()).contains(&x))
                .map(|column| index + column);
        }
        index += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    None
}

/// Lines of code that are coloured before a page is shown, more than a window has room for.
const LINES_BEFORE: usize = 200;
/// Lines of code that are coloured after that, for scrolling up.
const LINES_AFTER: usize = 1500;

/// Finds the tokens of the code in `texts`, which start with the newest, so that no frame has to. For
/// the thread that loads them: what a window shows is done on return, and another thread goes on.
pub fn prepare_code<'a>(texts: impl Iterator<Item = &'a str>) {
    let mut lines = 0;
    let mut later: Vec<(String, String)> = Vec::new();
    'texts: for text in texts.filter(|text| text.contains("```") || text.contains("~~~")) {
        for block in parse_markdown(text).blocks.into_iter().rev() {
            let BlockKind::CodeBlock { lang, code } = block.kind else {
                continue;
            };
            // Loading a grammar takes too long to wait for here.
            if !prepare(&lang, &code, None) {
                continue;
            }
            lines += code.lines().count();
            if lines <= LINES_BEFORE {
                tokens(&lang, &code);
            } else if lines <= LINES_BEFORE + LINES_AFTER {
                later.push((lang, code));
            } else {
                break 'texts;
            }
        }
    }
    if later.is_empty() {
        return;
    }
    let work = move || {
        crate::perf::lower_worker_thread_priority();
        for (lang, code) in later {
            tokens(&lang, &code);
        }
    };
    if let Err(error) = std::thread::Builder::new().name("hexu-code".into()).spawn(work) {
        log::warn!("no thread to colour code ahead: {error}");
    }
}

const MAX_HIGHLIGHTED_SOURCES: usize = 16;
const MAX_HIGHLIGHTED_SOURCE_BYTES: usize = 1 << 20;

struct CachedHighlightedSource {
    key: LayoutCacheKey,
    lang: Box<str>,
    source: Box<str>,
    job: Arc<LayoutJob>,
}

#[derive(Default)]
struct HighlightedSourceCache {
    entries: Vec<CachedHighlightedSource>,
    bytes: usize,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl HighlightedSourceCache {
    fn get(&mut self, key: LayoutCacheKey, lang: &str, source: &str) -> Option<Arc<LayoutJob>> {
        let pos = self.entries.iter().position(|e| {
            e.key == key && e.lang.as_ref() == lang && e.source.as_ref() == source
        })?;
        if pos != 0 {
            let entry = self.entries.remove(pos);
            self.entries.insert(0, entry);
        }
        #[cfg(test)]
        {
            self.hits += 1;
        }
        Some(Arc::clone(&self.entries[0].job))
    }

    fn insert(&mut self, key: LayoutCacheKey, lang: &str, source: &str, job: Arc<LayoutJob>) {
        #[cfg(test)]
        {
            self.misses += 1;
        }
        let weight = lang.len() + source.len();
        if weight > MAX_HIGHLIGHTED_SOURCE_BYTES {
            return;
        }
        while self.entries.len() >= MAX_HIGHLIGHTED_SOURCES
            || self.bytes.saturating_add(weight) > MAX_HIGHLIGHTED_SOURCE_BYTES
        {
            let Some(evicted) = self.entries.pop() else {
                break;
            };
            self.bytes = self
                .bytes
                .saturating_sub(evicted.lang.len() + evicted.source.len());
        }
        self.bytes = self.bytes.saturating_add(weight);
        self.entries.insert(
            0,
            CachedHighlightedSource {
                key,
                lang: Box::from(lang),
                source: Box::from(source),
                job,
            },
        );
    }
}

thread_local! {
    static HIGHLIGHTED_SOURCE_CACHE: std::cell::RefCell<HighlightedSourceCache> =
        std::cell::RefCell::new(HighlightedSourceCache::default());
}

/// Highlighted source for a viewer that has no block to cache it in.
pub fn highlighted_source(
    ui: &Ui,
    p: &Palette,
    source: &str,
    lang: &str,
    font_size: f32,
) -> Arc<LayoutJob> {
    let key = LayoutCacheKey::new(p, font_size);
    if let Some(job) = HIGHLIGHTED_SOURCE_CACHE.with(|c| c.borrow_mut().get(key, lang, source)) {
        return job;
    }
    if !is_ready(lang, source, ui.ctx()) {
        return Arc::new(highlight_code_job(source, "", p, font_size));
    }
    let job = Arc::new(highlight_code_job(source, lang, p, font_size));
    HIGHLIGHTED_SOURCE_CACHE.with(|c| c.borrow_mut().insert(key, lang, source, Arc::clone(&job)));
    job
}

/// Code block inside a [`CachedMarkdown`] document that participates in cross-block selection.
#[allow(clippy::too_many_arguments)]
fn doc_code_area(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    galley: Arc<Galley>,
    min_line_height: f32,
    p: &Palette,
    doc_ctx: &mut DocRenderCtx<'_>,
    key: DocBlockKey,
    incoming: Option<&IncomingText>,
) {
    const CORNER: f32 = 8.0;
    let corner = if p.win2k || p.nextstep { 0.0 } else { CORNER };
    let scroll_key = format!("code/{:016x}", ui.make_persistent_id(id_salt).value());
    let bar = ui.available_rect_before_wrap().shrink2(vec2(corner, 0.0));
    let area = egui::ScrollArea::horizontal().auto_shrink([false, true]).scroll_bar_rect(bar);
    let mut tracked: Option<(Pos2, Option<ShapeIdx>, egui::Painter, Id)> = None;
    ui.scope(|ui| {
        let fade = std::mem::take(&mut ui.spacing_mut().scroll.fade.strength);
        let output = kept_scroll(ui, &scroll_key, area, |ui, area| {
            area.show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        let highlight_slot = doc_ctx.tracking.then(|| ui.painter().add(Shape::Noop));
                        let find_slot = find::slot(ui);
                        let sense = select_sense(ui);
                        let alloc_size = vec2(
                            galley.size().x.max(ui.available_width()),
                            galley.size().y.max(min_line_height),
                        );
                        let (rect, resp) = ui.allocate_exact_size(alloc_size, sense);
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
                        });
                        if ui.is_rect_visible(rect) {
                            paint_incoming_text(ui, rect.min, &galley, p.foreground, incoming);
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                        }
                        find::mark(ui, find_slot, rect.min, &galley);
                        if doc_ctx.tracking {
                            tracked = Some((rect.min, highlight_slot, ui.painter().clone(), resp.id));
                        }
                    });
            })
        });
        ui.spacing_mut().scroll.fade.strength = fade;
        let mut view = output.inner_rect.intersect(ui.min_rect());
        if let Some((origin, highlight_slot, painter, widget_id)) = tracked {
            doc_ctx.visible.push(VisibleBlock {
                key,
                hit_rect: view.intersect(ui.clip_rect()),
                content: VisibleContent::Text { galley, origin },
                highlight_slot,
                overlay_slot: None,
                painter,
                widget_id: Some(widget_id),
            });
        }
        view.max.y -= corner;
        let left = output.state.clamped_offset().x;
        let right = output.content_size.x - view.width() - left;
        let fill = ui.stack().bg_color();
        if fill != Color32::TRANSPARENT {
            paint_edge_fade(ui, view, egui::Direction::LeftToRight, left, fill);
            paint_edge_fade(ui, view, egui::Direction::RightToLeft, right, fill);
        }
    });
}

/// Code that scrolls sideways inside a [`titled_block`].
pub fn code_area(ui: &mut Ui, id_salt: impl std::hash::Hash + std::fmt::Debug, text: impl Into<egui::WidgetText>) {
    let text = text.into();
    /// Corner radius cleared by scrollbar and edge fades.
    const CORNER: f32 = 8.0;
    let corner = if win2k::is_active() || crate::nextstep::is_active() { 0.0 } else { CORNER };
    let key = format!("code/{:016x}", ui.make_persistent_id(id_salt).value());
    let bar = ui.available_rect_before_wrap().shrink2(vec2(corner, 0.0));
    let area = egui::ScrollArea::horizontal().auto_shrink([false, true]).scroll_bar_rect(bar);
    ui.scope(|ui| {
        let fade = std::mem::take(&mut ui.spacing_mut().scroll.fade.strength);
        let output = kept_scroll(ui, &key, area, |ui, area| {
            area.show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        let slot = find::slot(ui);
                        let text = text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
                        let resp = ui.add(egui::Label::new(Arc::clone(&text)).selectable(true).extend());
                        find::mark(ui, slot, resp.rect.min, &text);
                    });
            })
        });
        ui.spacing_mut().scroll.fade.strength = fade;
        // The area has no end on a page that scrolls.
        let mut view = output.inner_rect.intersect(ui.min_rect());
        view.max.y -= corner;
        let left = output.state.clamped_offset().x;
        let right = output.content_size.x - view.width() - left;
        let fill = ui.stack().bg_color();
        if fill != Color32::TRANSPARENT {
            paint_edge_fade(ui, view, egui::Direction::LeftToRight, left, fill);
            paint_edge_fade(ui, view, egui::Direction::RightToLeft, right, fill);
        }
    });
}

/// Gives each column its natural width, or shares `available` out when they do not all fit:
/// narrow columns keep their width and the rest split what is left, down to `min` each.
fn column_widths(mut widths: Vec<f32>, available: f32, min: f32) -> Vec<f32> {
    if widths.iter().sum::<f32>() <= available {
        return widths;
    }
    let mut open: Vec<usize> = (0..widths.len()).collect();
    let mut left = available;
    while !open.is_empty() {
        let share = (left / open.len() as f32).max(min).floor();
        let before = open.len();
        open.retain(|&i| {
            if widths[i] <= share {
                left -= widths[i];
                return false;
            }
            true
        });
        if open.len() == before {
            for i in open {
                widths[i] = share;
            }
            break;
        }
    }
    widths
}

#[allow(clippy::too_many_arguments)]
fn render_table(
    ui: &mut Ui,
    idx: usize,
    alignments: &[Alignment],
    has_header: bool,
    rows: &mut [Vec<TableCell>],
    tc: &mut TableCache,
    p: &Palette,
    font_size: f32,
    color: Color32,
    cwd: Option<&str>,
    doc_ctx: &mut DocRenderCtx<'_>,
) {
    const PAD_X: f32 = 12.0;
    const PAD_Y: f32 = 7.0;
    const MIN_COLUMN: f32 = 88.0;
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return;
    }
    let header = p.on_card();
    let palette_of = |row: usize| if row == 0 && has_header { &header } else { p };
    let weight_of = |row: usize| {
        if row == 0 && has_header {
            Weight::SemiBold
        } else {
            Weight::Regular
        }
    };
    let key = LayoutCacheKey::with_text_color(p, font_size, color);
    let (ppp_bits, atlas_resets) = crate::ui::widgets::frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    let measure_key = (key, ppp_bits, atlas_resets, ctx_uid);
    if tc.natural_key != Some(measure_key) || tc.natural_cols.len() != columns {
        tc.natural_key = Some(measure_key);
        tc.measured_rows = 0;
        tc.natural_cols.clear();
        tc.natural_cols.resize(columns, 0.0);
        tc.row_heights.clear();
    }
    let last = rows.len() - 1;
    let start_row = tc.measured_rows.min(last);
    // Preserve the full layout on append for active selection, navigation and screen
    // readers. Win2k draws dividers inside the row instead of allocating a hairline.
    if std::mem::take(&mut tc.appended) && rows.len() > 1 && !tc.row_heights.is_empty()
        && (p.win2k || doc_ctx.tracking || find::is_active()
            || ui.ctx().accesskit_node_builder(Id::NULL, |_| ()).is_some())
    {
        tc.row_heights.clear();
    }
    let mut natural = Vec::new();
    #[cfg(test)]
    { tc.measured = 0; }
    for (r, row) in rows.iter_mut().enumerate().skip(start_row) {
        #[cfg(test)]
        { tc.measured += 1; }
        let maxima = if r == last {
            natural.clone_from(&tc.natural_cols);
            &mut natural
        } else {
            &mut tc.natural_cols
        };
        let row_palette = palette_of(r);
        let row_key = LayoutCacheKey::with_text_color(row_palette, font_size, color);
        for (cell, widest) in row.iter_mut().zip(maxima) {
            let width = match cell.natural_width {
                Some((k, width)) if k == measure_key => width,
                _ => {
                    let mut job = build_inline_job(&cell.spans, row_palette, font_size, weight_of(r), color);
                    job.wrap.max_width = f32::INFINITY;
                    let mut natural = ui.painter().layout_job(job);
                    align_filled_rows(&mut natural);
                    if cell.cache.job_key != Some(row_key) || cell.cache.job.is_none() {
                        cell.cache.job = Some(Arc::clone(&natural.job));
                        cell.cache.job_key = Some(row_key);
                    }
                    let right_extent = if natural.mesh_bounds.is_finite() {
                        natural.size().x.max(natural.mesh_bounds.right())
                    } else {
                        natural.size().x
                    };
                    let width = right_extent.ceil() + 1.0;
                    cell.natural_width = Some((measure_key, width));
                    width
                }
            };
            *widest = widest.max(width + 2.0 * PAD_X);
        }
    }
    tc.measured_rows = last;

    let avail_w = ui.available_width() - if p.win2k { 4.0 } else { 2.0 };
    let layout_key = (key, avail_w.to_bits(), ppp_bits, atlas_resets, ctx_uid);
    let widths = column_widths(natural, avail_w, MIN_COLUMN);
    if tc.layout_key != Some(layout_key) || tc.widths != widths {
        tc.layout_key = Some(layout_key);
        tc.widths = widths;
        tc.row_heights.clear();
    }
    let total: f32 = tc.widths.iter().sum();
    #[cfg(test)]
    { tc.laid_out = 0; }

    let corner_radius: u8 = if p.win2k || p.nextstep {
        0
    } else if p.macos9 || p.winxp {
        4
    } else {
        8
    };
    let framed = |ui: &mut Ui| {
        let corner = f32::from(corner_radius);
        let key_str = format!("table/{:016x}", ui.make_persistent_id(idx).value());
        let bar = ui.available_rect_before_wrap().shrink2(vec2(corner, 0.0));
        let area = egui::ScrollArea::horizontal().scroll_bar_rect(bar);
        let fade = std::mem::take(&mut ui.spacing_mut().scroll.fade.strength);
        let output = kept_scroll(ui, &key_str, area, |ui, area| {
            area.show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.set_width(total);
                let row_count = rows.len();
                let clip = ui.clip_rect();
                let find_active = find::is_active();
                let origin_x = ui.cursor().left();
                let mut cur_y = ui.cursor().top();
                let mut skipped_y = 0.0_f32;
                for (r, row) in rows.iter_mut().enumerate() {
                    let has_rule = r + 1 < row_count;
                    if let Some(&cached_h) = tc.row_heights.get(r) {
                        let step = cached_h + if has_rule && !p.win2k { 1.0 } else { 0.0 };
                        if cur_y + cached_h < clip.top() - 120.0 || cur_y > clip.bottom() + 120.0 {
                            if find_active {
                                let area = Rect::from_min_size(
                                    pos2(origin_x, cur_y),
                                    vec2(total, cached_h),
                                );
                                find::skip(area, |needle| {
                                    row.iter()
                                        .map(|cell| count_spans_matches(&cell.spans, needle))
                                        .sum()
                                });
                            }
                            skipped_y += step;
                            cur_y += step;
                            continue;
                        }
                    }
                    if skipped_y > 0.0 {
                        ui.add_space(skipped_y);
                        skipped_y = 0.0;
                    }
                    #[cfg(test)]
                    { tc.laid_out += 1; }
                    let row_palette = palette_of(r);
                    let galleys: Vec<_> = row
                        .iter_mut()
                        .zip(&tc.widths)
                        .map(|(cell, width)| {
                            let spans = &cell.spans;
                            cell.cache.get_or_build_galley_colored(
                                ui,
                                row_palette,
                                font_size,
                                color,
                                width - 2.0 * PAD_X,
                                || build_inline_job(spans, row_palette, font_size, weight_of(r), color),
                            )
                        })
                        .collect();
                    let height = (galleys
                        .iter()
                        .map(|g| g.size().y)
                        .fold(line_height(font_size, 1.4), f32::max)
                        + 2.0 * PAD_Y)
                        .round();
                    if r < tc.row_heights.len() {
                        tc.row_heights[r] = height;
                    } else if r == tc.row_heights.len() {
                        tc.row_heights.push(height);
                    }
                    let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
                    if r == 0 && has_header {
                        let last = row_count == 1;
                        let top_r = corner_radius.saturating_sub(1);
                        let bottom_r = if last { top_r } else { 0 };
                        let radius = CornerRadius {
                            nw: top_r,
                            ne: top_r,
                            sw: bottom_r,
                            se: bottom_r,
                        };
                        if p.win2k {
                            // The header of a list.
                            let mut left = rect.left();
                            for width in &tc.widths {
                                let cell = Rect::from_x_y_ranges(left..=left + width, rect.y_range());
                                win2k::paint_bevel(ui.painter(), cell, win2k::FACE, win2k::Edge::Raised);
                                left = cell.right();
                            }
                        } else {
                            ui.painter().rect_filled(rect, radius, hover_fill(p));
                        }
                    }
                    let mut x = rect.left();
                    for (c, (galley, width)) in galleys.into_iter().zip(&tc.widths).enumerate() {
                        let visual_w = if galley.mesh_bounds.is_finite() {
                            galley.size().x.max(galley.mesh_bounds.right())
                        } else {
                            galley.size().x
                        };
                        let slack = (width - 2.0 * PAD_X - visual_w).max(0.0);
                        let shift = match alignments.get(c) {
                            Some(Alignment::Right) => slack,
                            Some(Alignment::Center) => slack * 0.5,
                            _ => 0.0,
                        };
                        let min = pos2((x + PAD_X + shift).round(), (rect.top() + PAD_Y).round());
                        let cell_box = Rect::from_min_size(pos2(x, rect.top()), vec2(*width, height));
                        let mut cell_ui = ui.new_child(
                            UiBuilder::new()
                                .id_salt((r, c))
                                .max_rect(Rect::from_min_size(min, galley.size()))
                                .layout(Layout::top_down(Align::Min)),
                        );
                        cell_ui.set_clip_rect(cell_box.intersect(ui.clip_rect()));
                        let cell_key = DocBlockKey { block: idx, row: r, col: c };
                        let cell = &mut row[c];
                        let incoming = IncomingText::active(&mut cell.incoming);
                        let before_len = doc_ctx.visible.len();
                        doc_inline_text(
                            &mut cell_ui,
                            row_palette,
                            galley,
                            &cell.spans,
                            cwd,
                            doc_ctx,
                            cell_key,
                            None,
                            incoming,
                        );
                        if doc_ctx.visible.len() > before_len {
                            let vb = doc_ctx.visible.last_mut().expect("pushed cell");
                            vb.hit_rect = cell_box.intersect(cell_ui.clip_rect());
                        }
                        x += width;
                    }
                    let is_header = r == 0 && has_header;
                    if p.win2k && !is_header {
                        // The lines of a grid.
                        let mut right = rect.left();
                        for width in &tc.widths[..columns - 1] {
                            right += width;
                            let line = Rect::from_x_y_ranges(right - 1.0..=right, rect.y_range());
                            ui.painter().rect_filled(line, 0.0, win2k::FACE);
                        }
                        if r + 1 < row_count {
                            let line = rect.with_min_y(rect.bottom() - 1.0);
                            ui.painter().rect_filled(line, 0.0, win2k::FACE);
                        }
                    } else if has_rule && !p.win2k {
                        hairline(ui, p);
                    }
                    cur_y = ui.cursor().top();
                }
                if skipped_y > 0.0 {
                    ui.add_space(skipped_y);
                }
            })
        });
        ui.spacing_mut().scroll.fade.strength = fade;
        let view = output.inner_rect.intersect(ui.min_rect());
        let left = output.state.clamped_offset().x;
        let right = output.content_size.x - view.width() - left;
        let fill = ui.stack().bg_color();
        if fill != Color32::TRANSPARENT {
            paint_edge_fade(ui, view, egui::Direction::LeftToRight, left, fill);
            paint_edge_fade(ui, view, egui::Direction::RightToLeft, right, fill);
        }
    };
    let mut frame = egui::Frame::new()
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(corner_radius));
    if p.win2k {
        frame = frame.fill(win2k::WINDOW).inner_margin(1.0);
    }
    frame.show(ui, framed);
}

fn count_spans_matches(spans: &[InlineSpan], needle: &[char]) -> usize {
    match spans {
        [span] => find::count(span.text(), needle),
        _ => find::count(&spans.iter().map(InlineSpan::text).collect::<String>(), needle),
    }
}

/// A line height on whole even points, so rows land on pixels and text stays centred in them.
pub fn line_height(font_size: f32, factor: f32) -> f32 {
    (font_size * factor * 0.5).round() * 2.0
}

/// Shift rows beginning with inline code right so their fill aligns with other rows.
pub(crate) fn align_filled_rows(galley: &mut Arc<Galley>) {
    if !galley.job.sections.iter().any(|s| s.format.background != Color32::TRANSPARENT) {
        return;
    }
    let mut chars = galley.job.text.char_indices();
    let mut moves = Vec::new();
    for (i, row) in galley.rows.iter().enumerate() {
        let first = chars.clone().next().map(|(at, _)| ByteIndex(at));
        let count = row.char_count_including_newline().0;
        if count > 0 {
            chars.nth(count - 1);
        }
        let section = |at| galley.job.sections.iter().find(|s| s.byte_range.contains(&at));
        let (Some(section), Some(glyph)) = (first.and_then(section), row.glyphs.first()) else {
            continue;
        };
        let missing = f32::from(section.format.background_margin.left) - glyph.pos.x;
        if section.format.background != Color32::TRANSPARENT && missing > 0.0 {
            moves.push((i, missing));
        }
    }
    if moves.is_empty() {
        return;
    }
    let galley = Arc::make_mut(galley);
    for (i, by) in moves {
        let row = &mut galley.rows[i];
        row.pos.x += by;
        galley.rect = galley.rect.union(row.rect());
        let drawn = row.visuals.mesh_bounds.translate(row.pos.to_vec2());
        galley.mesh_bounds = galley.mesh_bounds.union(drawn);
    }
}

/// The font of inline code in text of `size`.
pub(crate) fn inline_code_font(size: f32) -> FontId {
    FontId::monospace((size * 0.86 * 2.0).round() * 0.5)
}

fn build_inline_job(
    spans: &[InlineSpan],
    p: &Palette,
    size: f32,
    weight: Weight,
    color: Color32,
) -> LayoutJob {
    let factor = if weight == Weight::Regular { 1.4 } else { 1.3 };
    let base = TextFormat {
        font_id: weight.font_id(size),
        color,
        line_height: Some(line_height(size, factor)),
        ..Default::default()
    };
    let bold = TextFormat {
        font_id: Weight::SemiBold.font_id(size),
        ..base.clone()
    };
    let mut job = LayoutJob::default();
    for span in spans {
        let format = match span {
            InlineSpan::Text(_) => base.clone(),
            InlineSpan::Bold(_) => bold.clone(),
            InlineSpan::Italic(_) => TextFormat {
                italics: true,
                ..base.clone()
            },
            InlineSpan::BoldItalic(_) => TextFormat {
                italics: true,
                ..bold.clone()
            },
            InlineSpan::Strikethrough(_) => TextFormat {
                color: p.foreground_muted,
                ..base.clone()
            },
            InlineSpan::Code(_) => TextFormat {
                font_id: inline_code_font(size),
                color: p.status_text(color, p.surface2),
                background: p.surface2,
                background_margin: Margin::symmetric(4, 1),
                background_corner_radius: CornerRadius::same(if p.win2k || p.nextstep { 0 } else { 4 }),
                expand_bg: 0.0,
                ..base.clone()
            },
            InlineSpan::Link { .. } => TextFormat {
                color: p.accent_text(),
                ..base.clone()
            },
        };
        job.append(span.text(), 0.0, format);
    }
    job
}

/// `text` with what stands between backticks as code. Any other mark stays as written.
pub fn code_spans(text: &str) -> Vec<InlineSpan> {
    let parts: Vec<&str> = text.split('`').collect();
    let codes = parts.iter().skip(1).step_by(2);
    if parts.len() % 2 == 0 || codes.clone().any(|code| code.trim().is_empty() || code.contains('\n')) {
        return vec![InlineSpan::Text(text.to_owned())];
    }
    let span = |(i, part): (usize, &&str)| match i % 2 {
        0 => InlineSpan::Text((*part).to_owned()),
        _ => InlineSpan::Code((*part).to_owned()),
    };
    parts.iter().enumerate().filter(|(_, part)| !part.is_empty()).map(span).collect()
}

/// `spans` in lines of at most `width`, for text that is part of a control.
pub fn inline_galley(
    ui: &Ui,
    spans: &[InlineSpan],
    p: &Palette,
    (weight, size): (Weight, f32),
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = build_inline_job(spans, p, size, weight, color);
    for section in &mut job.sections {
        section.format.line_height = Some(line_height(size, 1.4));
    }
    job.wrap.max_width = width;
    let mut galley = ui.painter().layout_job(job);
    align_filled_rows(&mut galley);
    galley
}

/// `spans` for a small preview that cannot be clicked: in one color, with no fill behind code.
pub fn preview_job(spans: &[InlineSpan], size: f32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    for span in spans {
        let mut format = TextFormat::simple(Weight::Regular.font_id(size), color);
        match span {
            InlineSpan::Text(_) | InlineSpan::Link { .. } => {}
            InlineSpan::Bold(_) => format.font_id = Weight::SemiBold.font_id(size),
            InlineSpan::Italic(_) => format.italics = true,
            InlineSpan::BoldItalic(_) => {
                format.font_id = Weight::SemiBold.font_id(size);
                format.italics = true;
            }
            InlineSpan::Strikethrough(_) => format.strikethrough = Stroke::new(1.0, color),
            InlineSpan::Code(_) => {
                format.font_id = inline_code_font(size);
                format.valign = Align::Center;
            }
        }
        job.append(span.text(), 0.0, format);
    }
    job
}

/// A list being parsed.
struct OpenList {
    next_number: Option<u64>,
    first_block: usize,
    has_items: bool,
}

/// List item awaiting its first text.
#[derive(Clone, Copy)]
struct PendingItem {
    depth: u8,
    opens_list: bool,
    marker: ListMarker,
}

/// Collects blocks while `parse_markdown` walks the event stream.
#[derive(Default)]
struct BlockBuilder {
    blocks: Vec<MdBlock>,
    spans: Vec<InlineSpan>,
    heading: Option<u8>,
    quote_depth: usize,
    lists: Vec<OpenList>,
    item: Option<PendingItem>,
}

impl BlockBuilder {
    fn push(&mut self, kind: BlockKind) {
        let indent = LIST_INDENT_EMS * self.lists.len() as f32;
        self.blocks
            .push(MdBlock::new(kind, indent, self.quote_depth > 0));
    }

    /// Flushes inline text run as heading, list item, or paragraph.
    fn flush(&mut self) {
        while matches!(self.spans.last(), Some(InlineSpan::Text(t)) if t.trim().is_empty()) {
            self.spans.pop();
        }
        if self.spans.is_empty() {
            return;
        }
        let spans = link_addresses(std::mem::take(&mut self.spans));
        let kind = if let Some(level) = self.heading {
            BlockKind::Heading { level, spans }
        } else if let Some(item) = self.item.take() {
            BlockKind::ListItem {
                depth: item.depth,
                opens_list: item.opens_list,
                marker: item.marker,
                spans,
            }
        } else {
            BlockKind::Paragraph { spans }
        };
        self.push(kind);
    }

    /// Pushes non-inline block (list items starting with one still get markers).
    fn push_standalone(&mut self, kind: BlockKind) {
        self.flush();
        if let Some(item) = self.item.take() {
            self.push(BlockKind::ListItem {
                depth: item.depth,
                opens_list: item.opens_list,
                marker: item.marker,
                spans: vec![InlineSpan::Text(" ".to_owned())],
            });
        }
        self.push(kind);
    }

    fn start_item(&mut self) {
        let depth = self.lists.len().min(usize::from(u8::MAX)) as u8;
        let Some(list) = self.lists.last_mut() else {
            return;
        };
        let marker = match &mut list.next_number {
            Some(n) => {
                *n += 1;
                ListMarker::Number(*n - 1)
            }
            None => ListMarker::Bullet,
        };
        self.item = Some(PendingItem {
            depth,
            opens_list: !list.has_items,
            marker,
        });
        list.has_items = true;
    }

    /// Widens ordered-list indent for multi-digit indices.
    fn end_list(&mut self) {
        let Some(list) = self.lists.pop() else {
            return;
        };
        let digits = list
            .next_number
            .map_or(1, |next| next.saturating_sub(1).max(1).ilog10() + 1);
        if digits > 1 {
            let extra = 0.62 * (digits - 1) as f32;
            for block in &mut self.blocks[list.first_block..] {
                block.indent += extra;
            }
        }
    }
}

const LIST_INDENT_EMS: f32 = 1.5;

/// The first paragraph, heading or list item of `source`, without its markup.
pub fn first_text(source: &str) -> Option<String> {
    parse_markdown(source).blocks.iter().find_map(|block| {
        let (BlockKind::Heading { spans, .. } | BlockKind::Paragraph { spans } | BlockKind::ListItem { spans, .. }) =
            &block.kind
        else {
            return None;
        };
        let text: String = spans.iter().map(InlineSpan::text).collect();
        (!text.trim().is_empty()).then_some(text)
    })
}

struct Parsed {
    blocks: Vec<MdBlock>,
    settled: Settled,
    has_definitions: bool,
    open_fence: Option<OpenFence>,
}

/// Conservative check for whether any line spanning `parsed_len..source.len()` starts with up to
/// 3 spaces followed by `fence_char`, which is necessary for a CommonMark closing code fence.
fn lines_may_close_fence(source: &str, parsed_len: usize, fence_char: u8) -> bool {
    let line_start = source[..parsed_len].rfind('\n').map_or(0, |at| at + 1);
    for line in source[line_start..].split('\n') {
        let bytes = line.as_bytes();
        let spaces = bytes.iter().take_while(|&&b| b == b' ').count();
        if spaces <= 3 && bytes.get(spaces) == Some(&fence_char) {
            return true;
        }
    }
    false
}

/// Detects whether a top-level fenced code block slice is an unclosed column-0 code fence.
fn detect_open_fence(slice: &str, trailing_newlines: usize) -> Option<OpenFence> {
    let (open_line, body) = slice.split_once('\n')?;
    let first = *open_line.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let fence_len = open_line.bytes().take_while(|&b| b == first).count();
    if fence_len < 3 {
        return None;
    }
    // Check whether the final line closes the fence (0..=3 spaces, >= fence_len of `first`,
    // followed only by spaces/tabs).
    let raw_last = body.rsplit('\n').next().unwrap_or(body).as_bytes();
    let pending_spaces = if !body.ends_with('\n')
        && !raw_last.is_empty()
        && raw_last.len() <= 3
        && raw_last.iter().all(|&b| b == b' ')
    {
        raw_last.len() as u8
    } else {
        0
    };
    let last_line = body.strip_suffix('\n').unwrap_or(body);
    let last_line = last_line.rsplit('\n').next().unwrap_or(last_line);
    let trimmed_cr = last_line.strip_suffix('\r').unwrap_or(last_line);
    let bytes = trimmed_cr.as_bytes();
    let spaces = bytes.iter().take_while(|&&b| b == b' ').count();
    if spaces <= 3 {
        let run = bytes[spaces..].iter().take_while(|&&b| b == first).count();
        if run >= fence_len
            && bytes[spaces + run..]
                .iter()
                .all(|&b| b == b' ' || b == b'\t')
        {
            return None;
        }
    }
    Some(OpenFence {
        fence_char: first,
        trailing_newlines,
        pending_spaces,
    })
}

#[cfg(test)]
thread_local! {
    static PARSED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn parse_markdown(input: &str) -> Parsed {
    #[cfg(test)]
    PARSED_BYTES.set(PARSED_BYTES.get() + input.len());
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = BlockBuilder::default();
    let mut code: Option<(String, String, Option<usize>)> = None; // (language, text, fenced_start)
    let mut bold_depth: usize = 0;
    let mut italic_depth: usize = 0;
    let mut strike_depth: usize = 0;
    let mut link: Option<(String, String)> = None; // (url, label)
    let mut image: Option<(String, String)> = None; // (src, alt)
    let mut table: Option<(Vec<Alignment>, Vec<Vec<TableCell>>)> = None;

    let parser = Parser::new_ext(input, opts);
    let has_definitions = parser.reference_definitions().iter().next().is_some();
    let mut settled = Settled::default();
    let mut open_fence = None;
    // Two complete lines follow the start of a block up to here.
    let certain = input.rmatch_indices('\n').nth(1).map_or(0, |(at, _)| at);
    let mut depth = 0_usize;
    for (event, range) in parser.into_offset_iter() {
        if depth == 0 && range.start <= certain && !has_definitions && out.spans.is_empty() {
            let line = input[..range.start].trim_end_matches([' ', '\t']);
            settled = Settled { len: line.len(), blocks: out.blocks.len() };
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        match event {
            Event::Start(tag) => {
                open_fence = None;
                match tag {
                Tag::Heading { level, .. } => {
                    out.flush();
                    out.heading = Some(level as u8);
                }
                Tag::Paragraph => out.flush(),
                Tag::BlockQuote(_) => {
                    out.flush();
                    out.quote_depth += 1;
                }
                Tag::CodeBlock(kind) => {
                    let (lang, fenced_start) = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let col0 = range.start == 0
                                || input.as_bytes().get(range.start - 1) == Some(&b'\n');
                            let start = (col0
                                && depth == 1
                                && out.quote_depth == 0
                                && out.lists.is_empty()
                                && !has_definitions
                                && range.end == input.len())
                            .then_some(range.start);
                            (info.split_whitespace().next().unwrap_or("").to_owned(), start)
                        }
                        CodeBlockKind::Indented => (String::new(), None),
                    };
                    code = Some((lang, String::new(), fenced_start));
                }
                Tag::List(start) => {
                    out.flush();
                    out.lists.push(OpenList {
                        next_number: start,
                        first_block: out.blocks.len(),
                        has_items: false,
                    });
                }
                Tag::Item => out.start_item(),
                Tag::Strong => bold_depth += 1,
                Tag::Emphasis => italic_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { dest_url, .. } => link = Some((dest_url.into_string(), String::new())),
                Tag::Image { dest_url, .. } => {
                    image = Some((dest_url.into_string(), String::new()));
                }
                Tag::Table(alignments) => {
                    out.flush();
                    table = Some((alignments, Vec::new()));
                }
                Tag::TableHead | Tag::TableRow => {
                    if let Some((_, rows)) = &mut table {
                        rows.push(Vec::new());
                    }
                }
                _ => {}
            }
            }
            Event::End(tag) => match tag {
                TagEnd::Heading(_) => {
                    out.flush();
                    out.heading = None;
                }
                TagEnd::Paragraph => out.flush(),
                TagEnd::BlockQuote(_) => {
                    out.flush();
                    out.quote_depth = out.quote_depth.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text, fenced_start)) = code.take() {
                        prepare(&lang, &text, None);
                        let trimmed = text.trim_end_matches('\n');
                        let trailing_newlines = text.len() - trimmed.len();
                        if let Some(start) = fenced_start {
                            open_fence = detect_open_fence(&input[start..], trailing_newlines);
                        }
                        out.push_standalone(BlockKind::CodeBlock {
                            lang,
                            code: trimmed.to_owned(),
                        });
                    }
                }
                TagEnd::List(_) => out.end_list(),
                TagEnd::Item => {
                    out.flush();
                    out.item = None;
                }
                TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                TagEnd::Link => {
                    if let Some((url, label)) = link.take() {
                        let label = if label.is_empty() { url.clone() } else { label };
                        out.spans.push(InlineSpan::Link { label, url });
                    }
                }
                TagEnd::Image => {
                    if let Some((src, alt)) = image.take() {
                        if table.is_some() {
                            let label = if alt.is_empty() { src.clone() } else { alt };
                            out.spans.push(InlineSpan::Link { label, url: src });
                        } else {
                            out.push_standalone(BlockKind::Image { alt, src });
                        }
                    }
                }
                TagEnd::TableCell => {
                    let cell = TableCell::new(link_addresses(std::mem::take(&mut out.spans)));
                    if let Some(row) = table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                        row.push(cell);
                    }
                }
                TagEnd::Table => {
                    if let Some((alignments, rows)) = table.take() {
                        out.push_standalone(BlockKind::Table {
                            alignments,
                            has_header: true,
                            rows,
                        });
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if let Some((_, buf, _)) = &mut code {
                    buf.push_str(&text);
                } else if let Some((_, alt)) = &mut image {
                    alt.push_str(&text);
                } else if let Some((_, label)) = &mut link {
                    label.push_str(&text);
                } else {
                    push_styled_span(
                        &mut out.spans,
                        text.into_string(),
                        bold_depth > 0,
                        italic_depth > 0,
                        strike_depth > 0,
                    );
                }
            }
            Event::Code(text) => {
                if let Some((_, buf)) = image.as_mut().or(link.as_mut()) {
                    buf.push_str(&text);
                } else {
                    out.spans.push(InlineSpan::Code(text.into_string()));
                }
            }
            Event::SoftBreak => {
                if let Some((_, buf)) = image.as_mut().or(link.as_mut()) {
                    buf.push(' ');
                } else {
                    out.spans.push(InlineSpan::Text(" ".to_owned()));
                }
            }
            Event::HardBreak => out.spans.push(InlineSpan::Text("\n".to_owned())),
            Event::Rule => out.push_standalone(BlockKind::Rule),
            Event::TaskListMarker(done) => {
                if let Some(item) = &mut out.item {
                    item.marker = ListMarker::Task(done);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                out.spans.push(InlineSpan::Text(html.into_string()));
            }
            _ => {}
        }
    }
    out.flush();
    Parsed { blocks: out.blocks, settled, has_definitions, open_fence }
}

/// Auto-links bare URLs in plain text.
fn link_addresses(spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    // Fast path: skip allocating when there are no adjacent `Text` spans and no `"http"`.
    let mut needs_merge = false;
    let mut has_http = false;
    let mut prev_text = false;
    for span in &spans {
        if let InlineSpan::Text(t) = span {
            if prev_text {
                needs_merge = true;
            }
            if !has_http && t.contains("http") {
                has_http = true;
            }
            prev_text = true;
        } else {
            prev_text = false;
        }
    }
    if !needs_merge && !has_http {
        return spans;
    }

    // The parser splits text at characters that could have been markup, such as "_".
    let merged = if needs_merge {
        let mut merged: Vec<InlineSpan> = Vec::with_capacity(spans.len());
        for span in spans {
            match (merged.last_mut(), span) {
                (Some(InlineSpan::Text(text)), InlineSpan::Text(more)) => text.push_str(&more),
                (_, span) => merged.push(span),
            }
        }
        merged
    } else {
        spans
    };
    if !has_http {
        return merged;
    }

    let mut out = Vec::with_capacity(merged.len());
    for span in merged {
        let InlineSpan::Text(text) = span else {
            out.push(span);
            continue;
        };
        if !text.contains("http") || web_address(&text).is_none() {
            out.push(InlineSpan::Text(text));
            continue;
        }
        let mut rest = text.as_str();
        while let Some(range) = web_address(rest) {
            if range.start > 0 {
                out.push(InlineSpan::Text(rest[..range.start].to_owned()));
            }
            let url = rest[range.clone()].to_owned();
            out.push(InlineSpan::Link { label: url.clone(), url });
            rest = &rest[range.end..];
        }
        if !rest.is_empty() {
            out.push(InlineSpan::Text(rest.to_owned()));
        }
    }
    out
}

/// Where the first web address in `text` is, without the punctuation of the sentence around it.
fn web_address(text: &str) -> Option<Range<usize>> {
    let starts = text.match_indices("http").filter(|(at, _)| {
        !text[..*at].ends_with(char::is_alphanumeric)
    });
    for (start, _) in starts {
        let address = &text[start..];
        let Some(host) = ["https://", "http://"].iter().find_map(|s| address.strip_prefix(s)) else {
            continue;
        };
        let scheme = address.len() - host.len();
        let ends = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`');
        let mut address = &address[..address.find(ends).unwrap_or(address.len())];
        loop {
            let unopened = |open, close| {
                address.ends_with(close) && address.matches(close).count() > address.matches(open).count()
            };
            let outside = address.ends_with(['.', ',', ':', ';', '!', '?', '\'', '*', '…'])
                || unopened('(', ')')
                || unopened('[', ']')
                || unopened('{', '}');
            if !outside {
                break;
            }
            address = &address[..address.char_indices().next_back()?.0];
        }
        if address.len() > scheme {
            return Some(start..start + address.len());
        }
    }
    None
}

fn push_styled_span(
    spans: &mut Vec<InlineSpan>,
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
) {
    if text.is_empty() {
        return;
    }
    spans.push(if strike {
        InlineSpan::Strikethrough(text)
    } else if bold && italic {
        InlineSpan::BoldItalic(text)
    } else if bold {
        InlineSpan::Bold(text)
    } else if italic {
        InlineSpan::Italic(text)
    } else {
        InlineSpan::Text(text)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_of_code_is_laid_out_again_for_the_colours_of_catppuccin() {
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let catppuccin = Palette { catppuccin: true, ..p };
        assert_ne!(LayoutCacheKey::new(&p, 13.0), LayoutCacheKey::new(&catppuccin, 13.0));
    }

    #[test]
    fn code_changes_its_colors_between_gruvbox_and_a_plugin_theme_with_the_same_palette() {
        let ctx = egui::Context::default();
        let code = "fn main() { let word = \"text\"; }";
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !is_ready("rust", code, &ctx) {
            assert!(std::time::Instant::now() < deadline, "the grammar never loaded");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let gruvbox = Palette::for_theme(crate::theme::ThemeKind::GruvboxDark);
        let plugin = Palette { gruvbox: false, ..gruvbox };
        let colors = |job: &LayoutJob| job.sections.iter().map(|s| s.format.color).collect::<Vec<_>>();
        let mut kept = CachedJob::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let fresh = [gruvbox, plugin].map(|p| colors(&highlight_code_job(code, "rust", &p, 13.0)));
            assert_ne!(fresh[0], fresh[1]);
            for (p, fresh) in [(gruvbox, &fresh[0]), (plugin, &fresh[1]), (gruvbox, &fresh[0])] {
                assert_eq!(&colors(&highlighted_source(ui, &p, code, "rust", 13.0)), fresh);
                assert_eq!(colors(&kept.code_galley(ui, &p, 13.0, "rust", code).job), colors(
                    &CachedJob::default().code_galley(ui, &p, 13.0, "rust", code).job
                ));
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn a_cached_job_shares_text_and_rewraps_like_a_fresh_job() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let mut cache = CachedJob::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            crate::ui::widgets::begin_frame(ui.ctx());
            let mut p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
            let spans = [InlineSpan::Text("one two three ".repeat(12)), InlineSpan::Code("code".into())];
            for (width, size, changed) in [(240.0, 14.0, false), (90.0, 14.0, false), (90.0, 16.0, false), (90.0, 16.0, true)] {
                if changed {
                    p.foreground = p.accent_bright;
                }
                let build = || build_inline_job(&spans, &p, size, Weight::Regular, p.foreground);
                let galley = cache.get_or_build_galley(ui, &p, size, width, build);
                assert!(Arc::ptr_eq(cache.job.as_ref().unwrap(), &galley.job));
                let fresh = CachedJob::default().get_or_build_galley(ui, &p, size, width, build);
                assert_eq!(galley, fresh);
                let hit = cache.get_or_build_galley(ui, &p, size, width, || panic!("rebuilt"));
                assert!(Arc::ptr_eq(&hit, &galley));
            }
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn zen_motion_only_fades_the_new_glyphs_as_a_reply_streams() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut md = CachedMarkdown::from_text("Old".into());
        let alphas = |md: &mut CachedMarkdown| {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                crate::ui::widgets::begin_frame(ui.ctx());
                md.render(ui, &p, test_md_style(), None);
            });
            let text = out.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == md.source => Some(text),
                _ => None,
            }).expect("the reply is painted");
            let row = &text.galley.rows[0];
            let alpha = |ch| {
                let glyph = row.glyphs.iter().find(|glyph| glyph.chr == ch).unwrap();
                row.visuals.mesh.vertices[glyph.first_vertex as usize].color.a()
            };
            let result = (alpha('O'), md.source.contains('n').then(|| alpha('n')), md.source.contains('x').then(|| alpha('x')));
            out.drop_without_applying_deltas();
            result
        };

        crate::motion::set_calm(true);
        crate::motion::set_zen_motion(true);
        crate::motion::tick(1.0, false);
        assert_eq!(alphas(&mut md), (255, None, None));

        md.append_incoming(" new", true);
        assert_eq!(alphas(&mut md), (255, Some(0), None));
        for frame in 1..=20 {
            crate::motion::tick(1.0 + f64::from(frame) / 60.0, false);
        }
        let (_, partial, _) = alphas(&mut md);
        assert!((1..255).contains(&partial.unwrap()));

        md.append_incoming(" next", true);
        assert_eq!(alphas(&mut md), (255, partial, Some(0)));

        crate::motion::set_zen_motion(false);
        assert_eq!(alphas(&mut md), (255, Some(255), Some(255)));
        crate::motion::set_calm(false);
    }

    #[test]
    fn code_that_is_being_written_looks_like_code_shown_at_once() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let code = "/* a comment\n over lines */\n\nfn next(cart: &Cart) -> bool {\n    \"é\n  text\"\n}\n\n";
        for lang in ["rust", "ts", "no such language"] {
            while !is_ready(lang, code, &ctx) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let mut incremental = CachedJob { grows: true, ..CachedJob::default() };
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for end in (1..=code.len()).filter(|&end| code.is_char_boundary(end)) {
                    let g = incremental.code_galley(ui, &p, 13.0, lang, &code[..end]);
                    let mut whole_cache = CachedJob::default();
                    let whole = whole_cache.code_galley(ui, &p, 13.0, lang, &code[..end]);
                    assert_eq!(g.text(), &code[..end]);
                    assert_eq!(g.rows.len(), whole.rows.len(), "{lang} {end}");
                    assert_eq!(g.rect, whole.rect, "{lang} {end}");
                    for (a, b) in g.rows.iter().zip(&whole.rows) {
                        assert_eq!(a.pos, b.pos, "{lang} {end}");
                        assert_eq!(a.ends_with_newline, b.ends_with_newline, "{lang} {end}");
                        assert_eq!(a.row.glyphs.len(), b.row.glyphs.len(), "{lang} {end}");
                    }
                }
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn known_code_is_shown_in_other_colours_and_sizes_without_parsing_it_again() {
        use crate::highlight::LINES;
        let ctx = egui::Context::default();
        let [dark, light] = [crate::theme::ThemeKind::PaseoDark, crate::theme::ThemeKind::Light].map(Palette::for_theme);
        assert!(dark.dark != light.dark);
        let code = "fn shown(again: &str) {\n    // twice\n}\nlet end = 1;";
        while !is_ready("rust", code, &ctx) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        prepare_code([format!("Text\n\n```rust\n{code}\n```").as_str()].into_iter());
        let colors = |galley: &Galley| -> Vec<Color32> {
            galley.rows.iter().flat_map(|row| row.row.visuals.mesh.vertices.iter().map(|v| v.color)).collect()
        };
        let mut md = CachedMarkdown::from_text(format!("```rust\n{code}\n```"));
        let mut grown = CachedMarkdown::from_text(String::new());
        for part in ["```rust\nfn shown", "(again: &str) {\n    // twice\n}\nlet", " end = 1;"] {
            grown.append(part);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                grown.render(ui, &dark, MdStyle { font_size: 13.0, code_font_size: 13.0, muted: false }, None);
            });
            output.textures_delta.clear();
        }
        LINES.set(0);
        for (p, size) in [(&dark, 13.0), (&light, 13.0), (&dark, 15.0), (&light, 13.0)] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let BlockKind::CodeBlock { lang, code } = md.blocks[0].kind.clone() else { panic!("a code block") };
                let shown = md.blocks[0].cache.code_galley(ui, p, size, &lang, &code);
                assert_eq!(LINES.get(), 0, "prepared code is not parsed in a frame");
                let BlockKind::CodeBlock { code: written, .. } = grown.blocks[0].kind.clone() else { panic!("a code block") };
                let grown = grown.blocks[0].cache.code_galley(ui, p, size, "rust", &written);
                assert!(LINES.get() <= 1, "only the line that is being written is parsed again");
                // Followed line by line, as before tokens were kept.
                let mut fresh = CachedJob { grows: true, ..CachedJob::default() };
                let fresh = fresh.code_galley(ui, p, size, &lang, &code);
                LINES.set(0);
                for galley in [&shown, &grown] {
                    assert_eq!(galley.rect, fresh.rect);
                    assert_eq!(colors(galley), colors(&fresh));
                }
                assert!(colors(&shown).iter().any(|color| *color != p.foreground));
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn a_table_is_measured_anew_when_a_theme_brings_other_fonts() {
        let ctx = egui::Context::default();
        let mut wide = crate::theme::fonts_of(false);
        for data in wide.font_data.values_mut() {
            Arc::make_mut(data).tweak.scale = 1.5;
        }
        ctx.set_fonts(wide);
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let style = MdStyle { font_size: 13.0, code_font_size: 13.0, muted: false };
        let source = "| Step | Before |\n|---|---|\n| Address | 1840 ms |\n";
        let widths = |md: &CachedMarkdown| -> Vec<f32> {
            let cells = md.blocks.iter().filter_map(|b| match &b.kind {
                BlockKind::Table { rows, .. } => Some(rows.iter().flatten()),
                _ => None,
            });
            cells.flatten().map(|cell| cell.natural_width.expect("measured").1).collect()
        };
        let show = |md: &mut CachedMarkdown| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                crate::ui::widgets::begin_frame(ui.ctx());
                md.render(ui, &p, style, None);
            });
            output.textures_delta.clear();
            widths(md)
        };
        let mut md = CachedMarkdown::from_text(source.to_owned());
        let before = show(&mut md);
        ctx.set_fonts(crate::theme::fonts_of(false));
        let after = show(&mut md);
        assert_ne!(before, after);
        assert_eq!(after, show(&mut CachedMarkdown::from_text(source.to_owned())));
    }

    #[test]
    fn a_growing_code_block_keeps_only_lines_that_still_hold() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        while !is_ready("rust", "fn a() {}", &ctx) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let show = |md: &mut CachedMarkdown, size: f32| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                md.render(ui, &p, MdStyle { font_size: size, code_font_size: size, muted: false }, None);
            });
            output.textures_delta.clear();
            let last = md.blocks.iter().rev().find(|b| matches!(b.kind, BlockKind::CodeBlock { .. }));
            last.map(|b| {
                let galley = b
                    .cache
                    .lines
                    .as_ref()
                    .map(|l| Arc::clone(&l.galley))
                    .or_else(|| b.cache.galley.clone())
                    .expect("laid out");
                (b.cache.lines.is_some(), galley)
            })
        };
        let mut md = CachedMarkdown::from_text(String::new());
        let mut source = String::new();
        for (delta, size, keeps) in [
            ("```rust\nfn a() {\n", 13.0, false),
            ("    let b = 1;\n", 13.0, true),
            ("    let c = \"x\"", 13.0, true),
            (";\n}\n``", 15.0, true),
            ("`\n", 15.0, true),
            ("\nText\n", 15.0, false),
        ] {
            source.push_str(delta);
            md.append(delta);
            let (kept, galley) = show(&mut md, size).expect("a code block");
            let (_, whole) = show(&mut CachedMarkdown::from_text(source.clone()), size).expect("a code block");
            assert_eq!(galley.text(), whole.text(), "{source:?}");
            assert_eq!(galley.rows.len(), whole.rows.len(), "{source:?}");
            assert_eq!(galley.rect, whole.rect, "{source:?}");
            assert_eq!(kept, keeps, "{source:?}");
        }
    }

    #[test]
    fn code_that_goes_on_sideways_fades_out() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 200.0));
        for (width, fades) in [(10, false), (200, true)] {
            let mut shown = 0;
            for _ in 0..3 {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        egui::Frame::new().fill(Color32::DARK_GRAY).show(ui, |ui| {
                            code_area(ui, "code", "x".repeat(width));
                        });
                    });
                });
                output.textures_delta.clear();
                let is_fade = |shape: &&egui::epaint::ClippedShape| match &shape.shape {
                    egui::Shape::Mesh(mesh) => {
                        mesh.calc_bounds().is_finite() && mesh.vertices.iter().any(|v| v.color.a() > 0)
                    }
                    _ => false,
                };
                shown = output.shapes.iter().filter(is_fade).count();
            }
            assert_eq!(shown > 0, fades, "{width}");
        }
    }

    fn text_of(spans: &[InlineSpan]) -> String {
        spans.iter().map(InlineSpan::text).collect()
    }

    #[test]
    fn an_excerpt_has_the_prose_only() {
        let text = "# Plan\n\nThe **new** `flow`:\n\n```mermaid\nA --> B\n```\n\n- one\n- [two](https://example.com)\n";
        let mut md = CachedMarkdown::from_text(text.to_owned());
        assert_eq!(md.excerpt(100), "Plan\nThe new flow:\n• one\n• two");
        assert_eq!(md.excerpt(9), "Plan\nThe…");
        md.append("\nMore.");
        assert!(md.excerpt(100).ends_with("More."));
    }

    #[test]
    fn a_preview_keeps_inline_styles_on_one_line() {
        let text = "## Done\n\n**Meet  Afterburner.** 🔥 A [theme](https://example.com) in `theme.rs`\nwith ~~no~~ *blue*.\n\n```rust\nfn main() {}\n```\n\n- 2 * 3 # 4\n";
        let spans = [
            InlineSpan::Text("Done".into()),
            InlineSpan::Text(" ".into()),
            InlineSpan::Bold("Meet Afterburner.".into()),
            InlineSpan::Text(" 🔥 A ".into()),
            InlineSpan::Text("theme".into()),
            InlineSpan::Text(" in ".into()),
            InlineSpan::Code("theme.rs".into()),
            InlineSpan::Text(" with ".into()),
            InlineSpan::Strikethrough("no".into()),
            InlineSpan::Text(" ".into()),
            InlineSpan::Italic("blue".into()),
            InlineSpan::Text(".".into()),
            InlineSpan::Text(" • ".into()),
            InlineSpan::Text("2 * 3 # 4".into()),
        ];
        assert_eq!(CachedMarkdown::from_text(text.into()).preview_spans(200), spans);

        let mut streamed = CachedMarkdown::default();
        streamed.append(text);
        assert_eq!(streamed.preview_spans(200), spans);
        assert_eq!(streamed.preview_spans(9), [
            InlineSpan::Text("Done".into()),
            InlineSpan::Text(" ".into()),
            InlineSpan::Bold("Meet…".into()),
        ]);
        assert!(CachedMarkdown::from_text("```\ncode\n```".into()).preview_spans(200).is_empty());
    }

    #[test]
    fn a_preview_of_a_growing_message_reads_whole_lines_of_its_start() {
        assert_eq!(first_lines("one\ntwo", 7), "one\ntwo");
        assert_eq!(first_lines("one\ntwo", 6), "one");
        assert_eq!(first_lines("ééé", 3), "é");
        let mut md = CachedMarkdown::default();
        md.append(&"word **bold** ".repeat(1000));
        assert_eq!(md.preview_spans(170), CachedMarkdown::from_text(md.source.clone()).preview_spans(170));
    }

    #[test]
    fn a_preview_in_lines_names_code_and_one_on_a_line_leaves_out_its_introduction() {
        let md = CachedMarkdown::from_text("First.\n\nFlow:\n\n```mermaid\nA-->B\n```\n\nLast.".into());
        let text = |spans: Vec<InlineSpan>| spans.iter().map(InlineSpan::text).collect::<String>();
        assert_eq!(text(md.preview_spans(200)), "First. Last.");
        assert_eq!(text(md.preview_lines(200)), "First.\nFlow:\nDiagram\nLast.");
        let intro = CachedMarkdown::from_text("Example:\n\n```sh\nls\n```".into());
        assert_eq!(text(intro.preview_spans(200)), "Example:");
    }

    #[test]
    fn a_preview_job_styles_each_span_in_one_color() {
        let color = Color32::from_gray(150);
        let md = CachedMarkdown::from_text("a **b** `c` [d](https://example.com) ~~e~~ *f* ***g***".into());
        let job = preview_job(&md.preview_spans(200), 11.5, color);
        assert_eq!(job.text, "a b c d e f g");
        let plain = TextFormat::simple(Weight::Regular.font_id(11.5), color);
        let bold = TextFormat::simple(Weight::SemiBold.font_id(11.5), color);
        for (text, format) in [
            ("a", plain.clone()),
            ("b", bold.clone()),
            ("c", TextFormat { font_id: inline_code_font(11.5), valign: Align::Center, ..plain.clone() }),
            ("d", plain.clone()),
            ("e", TextFormat { strikethrough: Stroke::new(1.0, color), ..plain.clone() }),
            ("f", TextFormat { italics: true, ..plain }),
            ("g", TextFormat { italics: true, ..bold }),
        ] {
            let at = ByteIndex(job.text.find(text).expect("the text"));
            let section = job.sections.iter().find(|s| s.byte_range.contains(&at)).expect("a section");
            assert_eq!(section.format, format, "{text}");
        }
    }

    #[test]
    fn inline_code_has_no_fill_behind_the_space_it_wraps_at() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let output = ctx.run_ui(Default::default(), |ui| {
            let spans = [
                InlineSpan::Text("See ".to_owned()),
                InlineSpan::Code("bun run bench --filter renderer --iterations 200 -v".to_owned()),
                InlineSpan::Text(" now.".to_owned()),
            ];
            let p = Palette::for_theme(crate::theme::ThemeKind::Light);
            let plain = build_inline_job(&spans, &p, 14.0, Weight::Regular, p.foreground);
            let margin = plain.sections[1].format.background_margin.rightf();
            assert!(margin > 0.0);
            let mut wraps = 0;
            for width in 60..=400 {
                let mut job = plain.clone();
                job.wrap.max_width = width as f32;
                let galley = ui.painter().layout_job(job);
                let (last, rows) = galley.rows.split_last().expect("rows");
                assert!(last.text().ends_with("now."));
                for row in rows.iter().filter(|row| row.glyphs.len() > 1 && row.text() != "See " && row.text().ends_with(' ')) {
                    let shown = &row.glyphs[row.glyphs.len() - 2];
                    let end = row.visuals.mesh_bounds.right();
                    assert!((end - shown.max_x() - margin).abs() <= 1.0, "{width}: {:?} ends at {end}", row.text());
                    wraps += 1;
                }
            }
            assert!(wraps > 100, "{wraps}");
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn inline_code_stands_out_on_a_gray_card() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let mut md = CachedMarkdown::from_text("Run `cargo test` now".to_owned());
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            let mut fill = |p: &Palette| {
                let galley = md.single_paragraph_galley(ui, p, 14.0, 400.0).unwrap();
                galley.job.sections.iter().map(|section| section.format.background).find(|c| *c != Color32::TRANSPARENT)
            };
            assert_eq!(fill(&p), Some(p.surface2));
            assert_ne!(fill(&p.on_card()), Some(p.surface1), "one document is shown on a page and on a card");
            assert_eq!(fill(&p), Some(p.surface2));
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_row_that_starts_with_code_starts_at_its_fill() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            let spans = [
                InlineSpan::Text("aaaa bbbb ".to_owned()),
                InlineSpan::Code("cccc".to_owned()),
            ];
            let p = Palette::for_theme(crate::theme::ThemeKind::Light);
            let mut job = build_inline_job(&spans, &p, 14.0, Weight::Regular, p.foreground);
            job.wrap.max_width = 76.0;
            let mut galley = ui.painter().layout_job(job);
            align_filled_rows(&mut galley);
            let starts: Vec<_> = galley
                .rows
                .iter()
                .map(|row| (row.text(), row.pos.x + row.glyphs[0].pos.x))
                .collect();
            assert_eq!(starts, [("aaaa bbbb ".to_owned(), 0.0), ("cccc".to_owned(), 4.0)]);
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn web_addresses_in_text_are_links() {
        let linked = |source: &str| {
            let blocks = parse_markdown(source).blocks;
            let BlockKind::Paragraph { spans } = &blocks[0].kind else {
                panic!("expected a paragraph");
            };
            assert_eq!(text_of(spans), source);
            let urls = spans.iter().filter_map(|span| match span {
                InlineSpan::Link { url, .. } => Some(url.clone()),
                _ => None,
            });
            urls.collect::<Vec<_>>()
        };
        assert_eq!(linked("See https://a.dev/x_y_z?q=1."), ["https://a.dev/x_y_z?q=1"]);
        assert_eq!(linked("(http://a.dev/b_(c)), https://b.dev"), ["http://a.dev/b_(c)", "https://b.dev"]);
        assert!(linked("xhttps://a.dev and https:// and http").is_empty());
    }

    #[test]
    fn ordered_ranges_advance_across_wraps_and_newlines() {
        let ctx = egui::Context::default();
        let output = ctx.run_ui(Default::default(), |ui| {
            let text = "a é中 bc\n\nxyz ".repeat(64);
            let job = LayoutJob::simple(text.clone(), FontId::monospace(10.0), Color32::WHITE, 36.0);
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            let mut cursor = RowCursor::new(&galley);
            for start in 0..text.chars().count() {
                for end in [start + 1, start + 7] {
                    let fresh = row_parts(&galley, start..end);
                    assert!(cursor.parts(start..end).eq(fresh));
                }
            }
            assert_eq!(cursor.row + 1, galley.rows.len());
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn a_line_under_wrapped_text_leaves_out_the_space_at_the_wrap() {
        let ctx = egui::Context::default();
        let mut parts = Vec::new();
        let output = ctx.run_ui(Default::default(), |ui| {
            let job = LayoutJob::simple(
                "aaaa bbbb cc".to_owned(),
                FontId::monospace(10.0),
                Color32::WHITE,
                40.0,
            );
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            parts = row_parts(&galley, 2..12).collect();
            let row = &galley.rows[0];
            assert_eq!(row.glyphs.last().map(|g| g.chr), Some(' '));
            assert_eq!(parts[0].0.left(), row.glyphs[2].pos.x);
            assert_eq!(parts[0].0.right(), row.glyphs[3].max_x());
            assert_eq!(row_parts(&galley, 0..2).count(), 1);
        });
        output.drop_without_applying_deltas();
        assert_eq!(parts.len(), 3);
        assert!(parts.windows(2).all(|p| p[0].0.bottom() <= p[1].0.top()));
    }

    #[test]
    fn a_streamed_document_reads_like_the_whole() {
        const PARTS: &[&str] = &[
            "\n", "\n", "\n", "\n\n", "\n\n", " ", "  ", "    ", "\t", "\r\n", "a", "word ", "b c", "1", "2", "10", ". ", ") ",
            "-", "- ", "* ", "+ ", "1. ", "2. ", "- [ ] ", "- [x] ", "#", "# ", "### ", "=", "===", "---", "***", "> ", ">", "```", "```rust\n",
            "~~~", "`", "``", "**", "*", "_", "~~", "|", "| a | b |\n", "|---|---|\n", "| 1 | 2 |\n", ":-:", "[", "]", "[a]", "[a]: ", "(", ")",
            "[x](http://y.z)", "![i](j.png)", "http://a.b/c", "<", "<div>", "</div>", "<!--", "-->", "<b>", "&amp;", "\\", "é", "—",
        ];
        let documents = std::env::var("HEXU_UI_FUZZ").map_or(2_000, |n| n.parse().expect("a number"));
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as usize % below
        };
        let mut settled = 0;
        for _ in 0..documents {
            let mut md = CachedMarkdown::default();
            for _ in 0..2 + next(40) {
                md.append(PARTS[next(PARTS.len())]);
                md.ensure_parsed();
                let whole = parse_markdown(&md.source).blocks;
                let same = whole.len() == md.blocks.len()
                    && whole.iter().zip(&md.blocks).all(|(a, b)| {
                        a.indent == b.indent && a.quoted == b.quoted && block_kind_eq(&a.kind, &b.kind)
                    });
                assert!(same, "{:?}\nwhole: {whole:#?}\nstreamed: {:#?}", md.source, md.blocks);
            }
            settled += usize::from(md.settled.blocks > 0);
        }
        assert!(settled > documents / 4, "only {settled} of {documents} documents settled");
    }

    #[test]
    fn streaming_a_table_parses_only_its_header_and_touched_lines() {
        let header = "| name | value |\n|---|---|\n";
        let partial = "| **par";
        let mut md = CachedMarkdown::from_text(format!("{header}{}{partial}", "| a | b |\n".repeat(512)));
        let delta = "tial** | value |\n| x | y |\n";
        PARSED_BYTES.set(0);
        md.append(delta);
        md.ensure_parsed();
        assert_eq!(PARSED_BYTES.get(), header.len() + partial.len() + delta.len());
        let next = "| one | two |\n";
        PARSED_BYTES.set(0);
        md.append(next);
        md.ensure_parsed();
        assert_eq!(PARSED_BYTES.get(), header.len() + next.len());
    }

    #[test]
    fn a_lone_pipe_after_a_table_does_not_reparse_finished_rows() {
        let header = "| name | value |\n|---|---|\n";
        let mut md = CachedMarkdown::from_text(format!("{header}{}", "| a | b |\n".repeat(512)));
        for (delta, tail, blocks) in [
            ("|", "|", 2),
            (" ", "| ", 2),
            ("x | y |\n| ", "| x | y |\n| ", 2),
            ("next", "| next", 1),
            (" | value |\n", "| next | value |\n", 1),
        ] {
            PARSED_BYTES.set(0);
            md.append(delta);
            md.ensure_parsed();
            assert_eq!(PARSED_BYTES.get(), header.len() + tail.len());
            assert_eq!(md.blocks.len(), blocks);
            let whole = parse_markdown(&md.source).blocks;
            assert_eq!(whole.len(), blocks);
            assert!(md.blocks.iter().zip(whole).all(|(a, b)| block_kind_eq(&a.kind, &b.kind)));
        }
    }

    #[test]
    fn table_appends_match_whole_documents_at_every_split() {
        let table = "| [ref] | b |\n|:---|---:|\n| 1 | 2 |\n| 3 | 4 |\n";
        for suffix in [
            "| **é** | `x\\|y` |\n| ~~gone~~ | ![a](b) |\n| [x](http://a.b) |",
            "| one\n| a | b | extra |\n| |\n|\n| more | text |",
            "| aa | bb |\r\n| 東京 | &amp; |\n\n# end",
            "| foo | [ref] |\n\n[ref]: https://example.com\n",
            "| foo | b |\n\n| a | b |\n|---|---|\n| c | d |",
            "| <b> | `code` |\n# Heading\n- list\n",
            "no leading pipe | value\n| a | b |\n\nnext",
        ] {
            let input = format!("Intro\n\n{table}{suffix}");
            let mut growing = CachedMarkdown::default();
            for (i, ch) in input.char_indices() {
                let end = i + ch.len_utf8();
                growing.append(&input[i..end]);
                growing.ensure_parsed();
                let mut split = CachedMarkdown::from_text(input[..end].to_owned());
                split.append(&input[end..]);
                split.ensure_parsed();
                for md in [&growing, &split] {
                    let whole = parse_markdown(&md.source).blocks;
                    assert_eq!(md.blocks.len(), whole.len(), "{:?}", md.source);
                    for (a, b) in md.blocks.iter().zip(whole) {
                        assert!(a.indent == b.indent && a.quoted == b.quoted && block_kind_eq(&a.kind, &b.kind),
                            "{:?}\nstreamed: {a:#?}\nwhole: {b:#?}", md.source);
                    }
                }
            }
        }
    }

    #[test]
    fn appended_table_rows_reuse_only_finished_heights_at_matching_widths() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let show = |md: &mut CachedMarkdown, width, size, theme| {
            let p = Palette::for_theme(theme);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 240.0))),
                ..Default::default()
            };
            let style = MdStyle { font_size: size, code_font_size: size, muted: false };
            let output = ctx.run_ui(input, |ui| {
                crate::ui::widgets::begin_frame(ui.ctx());
                md.render(ui, &p, style, None);
            });
            output.drop_without_applying_deltas();
            let cache = md.blocks[0].table_cache.as_ref().unwrap();
            ((cache.widths.clone(), cache.row_heights.clone(), md.blocks[0].height), cache.laid_out)
        };
        use crate::theme::ThemeKind::{Light, PaseoDark};
        let header = "| Task | State |\n|---|---|\n";
        let row = "| a longer task that can wrap across several lines | done |\n";
        let mut md = CachedMarkdown::from_text(format!("{header}{}| a | b", row.repeat(128)));
        show(&mut md, 480.0, 14.0, PaseoDark);
        for (delta, width, size, theme, reuse) in [
            (" |\n", 480.0, 14.0, PaseoDark, true),
            (row, 480.0, 14.0, PaseoDark, true),
            ("| a | [b](https://example.com/a/very/long/path/that/will/disappear", 480.0, 14.0, PaseoDark, false),
            (") |\n", 480.0, 14.0, PaseoDark, false),
            ("| a | a new widest value in the second column |\n", 480.0, 14.0, PaseoDark, false),
            (row, 300.0, 14.0, PaseoDark, false),
            (row, 300.0, 17.0, PaseoDark, false),
            (row, 300.0, 17.0, Light, false),
        ] {
            md.append(delta);
            let (layout, work) = show(&mut md, width, size, theme);
            let (fresh, _) = show(&mut CachedMarkdown::from_text(md.source.clone()), width, size, theme);
            assert_eq!(layout, fresh);
            if reuse {
                assert!(work < 20, "laid out {work} rows");
                let measured = md.blocks[0].table_cache.as_ref().unwrap().measured;
                assert!(measured <= 2, "rechecked widths of {measured} rows");
            }
        }
    }

    #[test]
    fn code_follows_a_theme_that_differs_only_in_its_code_colors() {
        let ctx = egui::Context::default();
        let code = "fn main() {}";
        let start = std::time::Instant::now();
        while !is_ready("rust", code, &ctx) {
            assert!(start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let dark = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut job = CachedJob::default();
            for p in [dark, Palette { tokyo_night: true, ..dark }] {
                let galley = job.code_galley(ui, &p, 13.0, "rust", code);
                let keyword = crate::highlight::Token::Keyword.color(&p);
                assert_eq!(galley.rows[0].visuals.mesh.vertices[0].color, keyword, "the color of fn");
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn code_is_laid_out_anew_for_a_theme_with_bold_tokens() {
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        assert_ne!(LayoutCacheKey::new(&p, 14.0), LayoutCacheKey::new(&Palette { eink: true, ..p }, 14.0));
        assert_ne!(LayoutCacheKey::new(&p, 14.0), LayoutCacheKey::new(&Palette { win2k: true, ..p }, 14.0));
        assert_ne!(LayoutCacheKey::new(&p, 14.0), LayoutCacheKey::new(&Palette { winxp: true, ..p }, 14.0));
        assert_ne!(LayoutCacheKey::new(&p, 14.0), LayoutCacheKey::new(&Palette { macos9: true, ..p }, 14.0));
    }

    #[test]
    fn consecutive_headings_use_tighter_vertical_gap() {
        assert_eq!(
            gap_between_kinds((BlockGapKind::Heading, 0.0), (BlockGapKind::Heading, 0.0)),
            10.0
        );
        assert_eq!(
            gap_between_kinds((BlockGapKind::Other, 0.0), (BlockGapKind::Heading, 0.0)),
            20.0
        );
        assert_eq!(
            gap_between_kinds((BlockGapKind::Heading, 0.0), (BlockGapKind::Other, 0.0)),
            8.0
        );
    }

    #[test]
    fn a_growing_table_keeps_the_layout_of_its_cells() {
        let mut md = CachedMarkdown::from_text("| a | b |\n|---|---|\n| 1 | 2 |\n| 3".to_owned());
        let widths = |md: &mut CachedMarkdown| {
            let BlockKind::Table { rows, .. } = &mut md.blocks[0].kind else {
                panic!("expected a table");
            };
            let key = LayoutCacheKey::new(&Palette::for_theme(crate::theme::ThemeKind::Light), 14.0);
            let had: Vec<_> = rows.iter().flatten().map(|cell| cell.natural_width.is_some()).collect();
            rows.iter_mut().flatten().for_each(|cell| cell.natural_width = Some(((key, 1f32.to_bits(), 0, 0), 1.0)));
            had
        };
        widths(&mut md);
        md.append("4 | 5 |\n");
        md.ensure_parsed();
        assert_eq!(widths(&mut md), [true, true, true, true, false, false]);
    }

    /// Each block as `indent|kind|text`.
    fn outline(source: &str) -> Vec<String> {
        parse_markdown(source)
            .blocks
            .iter()
            .map(|block| {
                let (kind, text) = match &block.kind {
                    BlockKind::Heading { level, spans } => (format!("h{level}"), text_of(spans)),
                    BlockKind::Paragraph { spans } => ("p".to_owned(), text_of(spans)),
                    BlockKind::CodeBlock { lang, code } => (format!("code {lang}"), code.clone()),
                    BlockKind::Image { alt, .. } => ("img".to_owned(), alt.clone()),
                    BlockKind::ListItem { marker, spans, .. } => {
                        (format!("{marker:?}"), text_of(spans))
                    }
                    BlockKind::Table { rows, .. } => ("table".to_owned(), rows.len().to_string()),
                    BlockKind::Rule => ("rule".to_owned(), String::new()),
                };
                let quote = if block.quoted { ">" } else { "" };
                format!("{quote}{:.2}|{kind}|{text}", block.indent)
            })
            .collect()
    }

    #[test]
    fn content_after_an_item_keeps_its_indent() {
        assert_eq!(
            outline("- one\n\n  more\n\n  ```sh\n  ls\n  ```\n  - nested\n\nafter"),
            [
                "1.50|Bullet|one",
                "1.50|p|more",
                "1.50|code sh|ls",
                "3.00|Bullet|nested",
                "0.00|p|after",
            ]
        );
    }

    #[test]
    fn long_ordered_lists_make_room_for_their_numbers() {
        let items: String = (1..=10).map(|n| format!("{n}. x\n")).collect();
        let blocks = outline(&items);
        assert_eq!(blocks.first().map(String::as_str), Some("2.12|Number(1)|x"));
        assert_eq!(blocks.last().map(String::as_str), Some("2.12|Number(10)|x"));
    }

    #[test]
    fn a_quote_keeps_its_paragraphs_and_lists() {
        assert_eq!(
            outline("> a\n>\n> - b\n\nc"),
            [">0.00|p|a", ">1.50|Bullet|b", "0.00|p|c"]
        );
    }

    #[test]
    fn task_markers_and_tables_parse() {
        assert_eq!(
            outline("- [x] done\n- [ ] open\n\n| a | b |\n|---|--:|\n| 1 | 2 |"),
            ["1.50|Task(true)|done", "1.50|Task(false)|open", "0.00|table|2"]
        );
    }

    #[test]
    fn columns_shrink_only_when_they_must() {
        assert_eq!(column_widths(vec![50.0, 60.0], 200.0, 40.0), [50.0, 60.0]);
        // The narrow column keeps its width; the wide ones split the rest.
        assert_eq!(
            column_widths(vec![50.0, 400.0, 300.0], 450.0, 40.0),
            [50.0, 200.0, 200.0]
        );
        // Too many columns: each stops at the minimum and the table scrolls.
        assert_eq!(column_widths(vec![90.0; 5], 200.0, 60.0), [60.0; 5]);
    }

    #[test]
    fn line_heights_are_even() {
        assert_eq!(line_height(15.0, 1.4), 22.0);
        assert_eq!(line_height(12.0, 1.45), 18.0);
    }

    fn run_md_frame(
        ctx: &egui::Context,
        time: &mut f64,
        step: f64,
        events: Vec<egui::Event>,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        *time += step;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 640.0))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                body(ui);
            });
        });
        out.textures_delta.clear();
        out
    }

    fn find_substring_edge(out: &egui::FullOutput, needle: &str, at_end: bool) -> Option<Pos2> {
        fn in_shape(shape: &Shape, needle: &str, at_end: bool) -> Option<Pos2> {
            match shape {
                Shape::Text(text) => {
                    let full = text.galley.text();
                    let byte_idx = full.find(needle)?;
                    let target_byte = if at_end { byte_idx + needle.len() } else { byte_idx };
                    let char_idx = full[..target_byte].chars().count();
                    let pos = text
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(char_idx));
                    Some(text.pos + pos.center().to_vec2())
                }
                Shape::Vec(shapes) => shapes.iter().find_map(|s| in_shape(s, needle, at_end)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| in_shape(&c.shape, needle, at_end))
    }

    fn find_substring_center(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        let start = find_substring_edge(out, needle, false)?;
        let end = find_substring_edge(out, needle, true)?;
        Some(pos2((start.x + end.x) * 0.5, (start.y + end.y) * 0.5))
    }

    fn find_exact_label(out: &egui::FullOutput, label: &str) -> Option<Pos2> {
        fn in_shape(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                Shape::Vec(shapes) => shapes.iter().find_map(|s| in_shape(s, label)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| in_shape(&c.shape, label))
    }

    fn has_selection_highlight_fill(out: &egui::FullOutput, fill: Color32) -> bool {
        fn in_shape(shape: &Shape, fill: Color32) -> bool {
            match shape {
                Shape::Rect(rect) => rect.fill == fill,
                Shape::Vec(shapes) => shapes.iter().any(|s| in_shape(s, fill)),
                _ => false,
            }
        }
        out.shapes.iter().any(|c| in_shape(&c.shape, fill))
    }

    fn copied_texts(out: &egui::FullOutput) -> Vec<String> {
        out.platform_output
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn primary_btn(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        }
    }

    fn secondary_btn(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn test_md_style() -> MdStyle {
        MdStyle {
            font_size: 14.0,
            code_font_size: 13.0,
            muted: false,
        }
    }

    #[test]
    fn cross_block_drag_selection_extracts_paragraphs_code_and_list() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = test_md_style();
        let mut md = CachedMarkdown::from_text(
            "Intro paragraph alpha.\n\n```text\nlet answer = 42;\n```\n\n- First list item\n- Second list item\n"
                .into(),
        );
        let mut time = 0.0;

        // Run two layout frames so nested horizontal ScrollAreas settle their height.
        run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            md.render(ui, &p, style, None);
        });
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            md.render(ui, &p, style, None);
        });
        let start = find_substring_edge(&out, "alpha.", false).expect("paragraph start");
        let end = find_substring_edge(&out, "First", true).expect("list end");

        // Drag from inside paragraph across code block into list item.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(start),
                primary_btn(start, true, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(end)],
            |ui| md.render(ui, &p, style, None),
        );
        assert!(
            has_selection_highlight_fill(&out, p.text_selection_fill()),
            "selection highlight should paint with Palette::text_selection_fill()"
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(end),
                primary_btn(end, false, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        assert!(has_active_selection(&ctx));

        // Cmd/Ctrl+C copies clean plain text across paragraph, code block, and list item.
        let out = run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            |ui| md.render(ui, &p, style, None),
        );
        assert_eq!(
            copied_texts(&out),
            vec!["alpha.\nlet answer = 42;\nFirst".to_owned()]
        );

        // Escape clears the active selection.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            |ui| md.render(ui, &p, style, None),
        );
        assert!(!has_active_selection(&ctx));
    }

    #[test]
    fn double_click_word_triple_click_block_and_shift_click_selection() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = test_md_style();
        let mut md = CachedMarkdown::from_text(
            "Hello wonderful world here.\n\nSecond paragraph content.\n".into(),
        );
        let mut time = 0.0;

        let out = run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            md.render(ui, &p, style, None);
        });
        let word_pos = find_substring_center(&out, "wonderful").expect("word pos");
        let second_end = find_substring_edge(&out, "Second", true).expect("second paragraph");

        // Double-click selects the word "wonderful".
        for _ in 0..2 {
            run_md_frame(
                &ctx,
                &mut time,
                0.05,
                vec![
                    egui::Event::PointerMoved(word_pos),
                    primary_btn(word_pos, true, egui::Modifiers::NONE),
                ],
                |ui| md.render(ui, &p, style, None),
            );
            run_md_frame(
                &ctx,
                &mut time,
                0.05,
                vec![
                    egui::Event::PointerMoved(word_pos),
                    primary_btn(word_pos, false, egui::Modifiers::NONE),
                ],
                |ui| md.render(ui, &p, style, None),
            );
        }
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![egui::Event::Copy], |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(copied_texts(&out), vec!["wonderful".to_owned()]);

        // Third click within multi-click delay selects the entire paragraph block.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(word_pos),
                primary_btn(word_pos, true, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(word_pos),
                primary_btn(word_pos, false, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![egui::Event::Copy], |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            copied_texts(&out),
            vec!["Hello wonderful world here.".to_owned()]
        );

        // Wait past multi-click window, click at start of "wonderful", then Shift+click into block 2.
        let word_start = find_substring_edge(&out, "wonderful", false).expect("word start");
        run_md_frame(
            &ctx,
            &mut time,
            1.0,
            vec![
                egui::Event::PointerMoved(word_start),
                primary_btn(word_start, true, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(word_start),
                primary_btn(word_start, false, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(second_end),
                primary_btn(second_end, true, egui::Modifiers::SHIFT),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(second_end),
                primary_btn(second_end, false, egui::Modifiers::SHIFT),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![egui::Event::Copy], |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            copied_texts(&out),
            vec!["wonderful world here.\nSecond".to_owned()]
        );
    }

    #[test]
    fn context_menu_select_all_and_copy_includes_tables_and_headings() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = test_md_style();
        let mut md = CachedMarkdown::from_text(
            "# Report\n\n> Quoted line\n\n| Key | Value |\n|---|---|\n| cpu | fast |\n".into(),
        );
        let mut time = 0.0;

        let out = run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            md.render(ui, &p, style, None);
        });
        let heading_pos = find_substring_center(&out, "Report").expect("heading pos");

        // Right-click opens selection context menu with Copy and Select All.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(heading_pos),
                secondary_btn(heading_pos, true),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(heading_pos),
                secondary_btn(heading_pos, false),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(heading_pos)],
            |ui| md.render(ui, &p, style, None),
        );
        let select_all_pos = find_exact_label(&out, "Select All").expect("Select All menu row");
        assert!(find_exact_label(&out, "Copy").is_some());

        // Click Select All.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(select_all_pos),
                primary_btn(select_all_pos, true, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(select_all_pos),
                primary_btn(select_all_pos, false, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        assert!(has_active_selection(&ctx));

        // Right-click again and click Copy -> preserves selection and copies entire document.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(heading_pos),
                secondary_btn(heading_pos, true),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(heading_pos),
                secondary_btn(heading_pos, false),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(heading_pos)],
            |ui| md.render(ui, &p, style, None),
        );
        let copy_pos = find_exact_label(&out, "Copy").expect("Copy menu row");
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(copy_pos),
                primary_btn(copy_pos, true, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(copy_pos),
                primary_btn(copy_pos, false, egui::Modifiers::NONE),
            ],
            |ui| md.render(ui, &p, style, None),
        );
        assert_eq!(
            copied_texts(&out),
            vec!["Report\nQuoted line\nKey\tValue\ncpu\tfast".to_owned()]
        );
    }

    #[test]
    fn inline_image_alt_text_is_atomic_on_copy() {
        let md = CachedMarkdown::from_text(
            "Before image.\n\n![Architecture diagram](arch.png)\n\n![](empty.png)\n\nAfter image."
                .into(),
        );
        assert_eq!(md.blocks.len(), 4);

        // Full range across paragraphs and both images preserves alt text and "[image]" fallback.
        let start = first_selectable_pos(&md.blocks).expect("first");
        let end = last_selectable_pos(&md.blocks).expect("last");
        assert_eq!(
            extract_selected_text(&md.blocks, start, end),
            "Before image.\nArchitecture diagram\n[image]\nAfter image."
        );

        // Ending at an interior offset inside the image atom snaps to the whole image atom.
        let into_image = TextPos {
            key: DocBlockKey { block: 1, row: 0, col: 0 },
            offset: 1,
        };
        assert_eq!(
            extract_selected_text(&md.blocks, start, into_image),
            "Before image.\nArchitecture diagram"
        );

        // Starting at an interior offset inside the image atom also keeps the whole image atom.
        assert_eq!(
            extract_selected_text(&md.blocks, into_image, end),
            "Architecture diagram\n[image]\nAfter image."
        );

        // Word and block selection on an image atom selects the entire image atom.
        let (w_start, w_end) = unit_range_in_doc(&md.blocks, into_image, SelectUnit::Word);
        assert_eq!(
            extract_selected_text(&md.blocks, w_start, w_end),
            "Architecture diagram"
        );

        // Interactive drag across rendered paragraph -> image -> paragraph extracts alt text.
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = test_md_style();
        let mut rendered = CachedMarkdown::from_text(
            "Lead text\n\n![System diagram](https://example.com/sys.png)\n\nTail text".into(),
        );
        let mut time = 0.0;
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            rendered.render(ui, &p, style, None);
        });
        let drag_start = find_substring_edge(&out, "Lead", false).expect("lead");
        let drag_end = find_substring_edge(&out, "Tail", true).expect("tail");
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(drag_start),
                primary_btn(drag_start, true, egui::Modifiers::NONE),
            ],
            |ui| rendered.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(drag_end)],
            |ui| rendered.render(ui, &p, style, None),
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(drag_end),
                primary_btn(drag_end, false, egui::Modifiers::NONE),
            ],
            |ui| rendered.render(ui, &p, style, None),
        );
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![egui::Event::Copy], |ui| {
            rendered.render(ui, &p, style, None);
        });
        assert_eq!(
            copied_texts(&out),
            vec!["Lead text\nSystem diagram\nTail".to_owned()]
        );
    }

    #[test]
    fn interactive_task_checkboxes_toggle_locally_invoke_callback_and_survive_append() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = test_md_style();
        let mut md = CachedMarkdown::from_text("- [ ] Ship selection\n- [x] Verify tests\n".into());
        assert_eq!(md.task_checked(0), Some(false));
        assert_eq!(md.task_checked(1), Some(true));

        let mut time = 0.0;
        let mut events_seen: Vec<TaskToggle> = Vec::new();
        let out = run_md_frame(&ctx, &mut time, 0.05, vec![], |ui| {
            let mut cb = |ev| events_seen.push(ev);
            md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
        });

        let first_text = find_substring_edge(&out, "Ship selection", false).expect("first task");
        let second_text = find_substring_edge(&out, "Verify tests", false).expect("second task");
        // Checkbox sits centered 12px left of the task item text (side=14, gap=5).
        let first_checkbox = pos2(first_text.x - 12.0, first_text.y);
        let second_checkbox = pos2(second_text.x - 12.0, second_text.y);

        // Click first checkbox -> false becomes true, callback fires, no text selection starts.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(first_checkbox)],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(first_checkbox),
                primary_btn(first_checkbox, true, egui::Modifiers::NONE),
            ],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(first_checkbox),
                primary_btn(first_checkbox, false, egui::Modifiers::NONE),
            ],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        assert_eq!(md.task_checked(0), Some(true));
        assert_eq!(md.task_checked(1), Some(true));
        assert!(!has_active_selection(&ctx));
        assert_eq!(
            events_seen,
            vec![TaskToggle {
                task_index: 0,
                checked: true,
                text: "Ship selection".to_owned(),
            }]
        );

        // Click second checkbox -> true becomes false.
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![egui::Event::PointerMoved(second_checkbox)],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(second_checkbox),
                primary_btn(second_checkbox, true, egui::Modifiers::NONE),
            ],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        run_md_frame(
            &ctx,
            &mut time,
            0.05,
            vec![
                egui::Event::PointerMoved(second_checkbox),
                primary_btn(second_checkbox, false, egui::Modifiers::NONE),
            ],
            |ui| {
                let mut cb = |ev| events_seen.push(ev);
                md.render_with_task_toggle(ui, &p, style, None, Some(&mut cb));
            },
        );
        assert_eq!(md.task_checked(1), Some(false));
        assert_eq!(events_seen.len(), 2);
        assert_eq!(
            events_seen[1],
            TaskToggle {
                task_index: 1,
                checked: false,
                text: "Verify tests".to_owned(),
            }
        );

        // Streaming append re-parses markdown but preserves local checkbox toggle overrides.
        md.append("- [ ] Third item\n");
        md.ensure_parsed();
        assert_eq!(md.task_checked(0), Some(true));
        assert_eq!(md.task_checked(1), Some(false));
        assert_eq!(md.task_checked(2), Some(false));
    }

    #[test]
    fn muted_style_toggle_updates_cached_markdown_text_color() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut md = CachedMarkdown::from_text("Hello world".into());

        let first_color = |md: &mut CachedMarkdown, muted: bool| -> Color32 {
            let style = MdStyle { font_size: 14.0, code_font_size: 13.0, muted };
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                crate::ui::widgets::begin_frame(ui.ctx());
                md.render(ui, &p, style, None);
            });
            let color = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "Hello world" => {
                        t.galley.job.sections.first().map(|sec| sec.format.color)
                    }
                    _ => None,
                })
                .expect("paragraph rendered");
            out.drop_without_applying_deltas();
            color
        };

        assert_eq!(first_color(&mut md, false), p.foreground);
        assert_eq!(first_color(&mut md, true), p.foreground_muted);
        assert_eq!(first_color(&mut md, false), p.foreground);
    }

    #[test]
    fn highlighted_source_cache_hits_invalidates_and_stays_bounded() {
        let ctx = egui::Context::default();
        let code = "fn cached_demo() -> usize { 42 }";
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !is_ready("rust", code, &ctx) {
            assert!(std::time::Instant::now() < deadline, "rust grammar timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        HIGHLIGHTED_SOURCE_CACHE.with(|c| *c.borrow_mut() = HighlightedSourceCache::default());
        let dark = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let light = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let first = highlighted_source(ui, &dark, code, "rust", 13.0);
            let second = highlighted_source(ui, &dark, code, "rust", 13.0);
            assert!(Arc::ptr_eq(&first, &second), "steady frame must reuse cached LayoutJob");
            HIGHLIGHTED_SOURCE_CACHE.with(|c| {
                let c = c.borrow();
                assert_eq!(c.misses, 1);
                assert_eq!(c.hits, 1);
            });

            // Theme and font size changes invalidate cleanly.
            let third = highlighted_source(ui, &light, code, "rust", 13.0);
            assert!(!Arc::ptr_eq(&first, &third));
            let fourth = highlighted_source(ui, &dark, code, "rust", 15.0);
            assert!(!Arc::ptr_eq(&first, &fourth));

            // Filling past MAX_HIGHLIGHTED_SOURCES stays strictly bounded.
            for i in 0..(MAX_HIGHLIGHTED_SOURCES * 3) {
                let snippet = format!("fn f_{i}() -> usize {{ {i} }}");
                let _ = highlighted_source(ui, &dark, &snippet, "rust", 13.0);
            }
            HIGHLIGHTED_SOURCE_CACHE.with(|c| {
                let c = c.borrow();
                assert!(c.entries.len() <= MAX_HIGHLIGHTED_SOURCES);
                assert!(c.bytes <= MAX_HIGHLIGHTED_SOURCE_BYTES);
            });
        });
        out.textures_delta.clear();
    }

    #[test]
    fn markdown_inline_styles_meet_contrast_in_every_theme() {
        use crate::theme::{ThemeKind, contrast};
        let spans = [
            InlineSpan::Text("plain ".into()),
            InlineSpan::Code("code".into()),
            InlineSpan::Strikethrough("strike".into()),
            InlineSpan::Link {
                label: "link".into(),
                url: "https://example.com".into(),
            },
        ];
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let min = p.least_contrast();
            for surface in [p.surface0, p.surface1] {
                for color in [p.foreground, p.foreground_muted, p.accent_text()] {
                    let ratio = contrast(color, surface);
                    assert!(ratio >= min, "{kind:?} text {color:?} on {surface:?}: {ratio:.2} < {min}");
                }
            }
            // Inline code pill text on `surface2` (both on page and on card).
            for pal in [p, p.on_card()] {
                let job = build_inline_job(&spans, &pal, 14.0, Weight::Regular, pal.foreground);
                let code_sec = &job.sections[1];
                assert_eq!(code_sec.format.background, pal.surface2);
                let ratio = contrast(code_sec.format.color, code_sec.format.background);
                assert!(
                    ratio >= min,
                    "{kind:?} inline code on {:?}: {ratio:.2} < {min}",
                    code_sec.format.background
                );
                let muted_job =
                    build_inline_job(&spans, &pal, 14.0, Weight::Regular, pal.foreground_muted);
                let muted_code = &muted_job.sections[1];
                let muted_ratio = contrast(muted_code.format.color, muted_code.format.background);
                assert!(
                    muted_ratio >= min,
                    "{kind:?} muted inline code on {:?}: {muted_ratio:.2} < {min}",
                    muted_code.format.background
                );
            }
            // Table header surface contrast across all themes.
            let header_bg = p.surface1.blend(hover_fill(&p));
            for color in [p.foreground, p.foreground_muted, p.accent_text()] {
                let ratio = contrast(color, header_bg);
                assert!(
                    ratio >= min,
                    "{kind:?} table header text {color:?} on {header_bg:?}: {ratio:.2} < {min}"
                );
            }
        }
    }

    #[test]
    fn table_cells_with_inline_code_measure_including_pill_margins() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = MdStyle { font_size: 14.0, code_font_size: 13.0, muted: false };
        let mut md = CachedMarkdown::from_text(
            "| Flag | Value |\n|---|---:|\n| `--locked` | `cargo_test` |\n".into(),
        );
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 240.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            crate::ui::widgets::begin_frame(ui.ctx());
            md.render(ui, &p, style, None);
        });
        out.drop_without_applying_deltas();

        let BlockKind::Table { rows, .. } = &md.blocks[0].kind else {
            panic!("expected table");
        };
        let tc = md.blocks[0].table_cache.as_ref().expect("table cache");
        for (c, cell) in rows[1].iter().enumerate() {
            let galley = cell.cache.galley.as_ref().expect("cell galley");
            assert_eq!(galley.rows.len(), 1, "inline code cell {c} should stay on one line");
            let col_inner = tc.widths[c] - 24.0;
            assert!(
                galley.mesh_bounds.right() <= col_inner + 0.5,
                "cell {c} pill right {} exceeds inner width {}",
                galley.mesh_bounds.right(),
                col_inner
            );
        }
    }

    #[test]
    fn small_font_task_checkbox_stays_inside_left_margin() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = MdStyle { font_size: 11.0, code_font_size: 10.0, muted: false };
        let mut md = CachedMarkdown::from_text("- [x] Compact task\n".into());
        let origin = pos2(40.0, 20.0);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            crate::ui::widgets::begin_frame(ui.ctx());
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(origin, vec2(320.0, 160.0)))
                    .layout(Layout::top_down(Align::Min)),
                |ui| md.render(ui, &p, style, None),
            );
        });
        let checkbox = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Rect(r) if r.fill == p.accent => Some(r.rect),
                _ => None,
            })
            .expect("checked task box");
        out.drop_without_applying_deltas();
        assert!(
            checkbox.left() >= origin.x,
            "checkbox left {} clipped past origin {}",
            checkbox.left(),
            origin.x
        );
    }

    #[test]
    fn win2k_culled_table_preserves_exact_total_height() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let p = Palette::for_theme(crate::theme::ThemeKind::Windows2000);
        let style = MdStyle { font_size: 13.0, code_font_size: 12.0, muted: false };
        let mut source = String::from("| Col A | Col B |\n|---|---|\n");
        for i in 0..40 {
            source.push_str(&format!("| row {i} | val {i} |\n"));
        }
        let mut md = CachedMarkdown::from_text(source);
        let render_height = |md: &mut CachedMarkdown, viewport_h: f32| -> f32 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, viewport_h))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                crate::ui::widgets::begin_frame(ui.ctx());
                md.render(ui, &p, style, None);
            });
            out.drop_without_applying_deltas();
            md.blocks[0].height
        };
        let full_h = render_height(&mut md, 4000.0);
        let culled_h = render_height(&mut md, 200.0);
        assert_eq!(
            culled_h, full_h,
            "win2k culled table height should match unculled height without 1px/row drift"
        );
    }
}
