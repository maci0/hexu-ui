use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::toast::{Kind, Toast};
use crate::ui::glass;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, cached_no_wrap_galley, elided_galley,
    frame_ctx_uid, frame_render_metrics, hover_fill, key_cap, label_at, lines_galley,
    paint_focus_ring, paint_hover, paint_icon, paint_meter, paint_spinner, paint_waiting_ring,
    row_galley_top, selected_fill,
};
use crate::{motion, win2k, winxp};
use egui::accesskit::{Live, Role};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, Color32, CornerRadius, Galley, Margin, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use crate::time::{Duration, Instant};

/// The widest text of a toast.
const TOAST_WIDTH: f32 = 400.0;
/// Most lines a toast title may span.
const TOAST_TITLE_MAX_LINES: usize = 2;
/// Most lines a toast detail may span when not an actionable single-line preview.
const TOAST_DETAIL_MAX_LINES: usize = 6;
/// Most lines an actionable toast detail may span.
const TOAST_ACTION_DETAIL_MAX_LINES: usize = 1;
/// Upper bound on markdown bytes fed into the toast parser.
const MAX_TOAST_MARKDOWN_BYTES: usize = 4096;
/// Upper bound on visible characters rendered inside a single toast text block.
const MAX_TOAST_VISIBLE_CHARS: usize = 600;
/// Most shaped toast markdown galleys retained in the per-thread cache.
const TOAST_GALLEY_CACHE_CAP: usize = 64;
/// Most shaped plain multi-line elided galleys retained in the per-thread cache.
const PLAIN_LINES_GALLEY_CACHE_CAP: usize = 64;
/// The disc of the icon with the space after it.
pub(super) const MARK: f32 = 31.0;
/// The space between two groups of a toast.
const TOAST_GAP: f32 = 12.0;
/// The space above and below the content of a toast.
pub(super) const TOAST_PAD: i8 = 9;
/// The space before the icon of a toast.
pub(super) const TOAST_LEFT: i8 = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct ToastStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastSpan {
    text: String,
    style: ToastStyle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastGalleyKey {
    text: String,
    base_weight: u8,
    bold_weight: u8,
    size_bits: u32,
    base_color: u32,
    bold_color: u32,
    code_fill: u32,
    code_fg: u32,
    link_color: u32,
    link_underline: u32,
    square_code: bool,
    max_width_q: u32,
    max_rows: usize,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlainLinesGalleyKey {
    text: String,
    weight: u8,
    size_bits: u32,
    color: u32,
    max_width_q: u32,
    max_rows: usize,
    ppp_bits: u32,
    atlas_resets: u32,
    ctx_uid: u64,
}

#[derive(Default)]
struct ToastGalleyCache {
    entries: VecDeque<(ToastGalleyKey, Arc<Galley>)>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl ToastGalleyCache {
    fn get(&mut self, key: &ToastGalleyKey) -> Option<Arc<Galley>> {
        let pos = self.entries.iter().position(|(k, _)| k == key);
        let hit = pos.map(|idx| {
            let entry = self.entries.remove(idx).expect("valid cache index");
            let galley = Arc::clone(&entry.1);
            self.entries.push_back(entry);
            galley
        });
        #[cfg(test)]
        if hit.is_some() {
            self.hits += 1;
        } else {
            self.misses += 1;
        }
        hit
    }

    fn insert(&mut self, key: ToastGalleyKey, galley: Arc<Galley>) {
        if self.entries.len() >= TOAST_GALLEY_CACHE_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back((key, galley));
    }
}

#[derive(Default)]
struct PlainLinesGalleyCache {
    entries: VecDeque<(PlainLinesGalleyKey, Arc<Galley>)>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl PlainLinesGalleyCache {
    fn get(&mut self, key: &PlainLinesGalleyKey) -> Option<Arc<Galley>> {
        let pos = self.entries.iter().position(|(k, _)| k == key);
        let hit = pos.map(|idx| {
            let entry = self.entries.remove(idx).expect("valid cache index");
            let galley = Arc::clone(&entry.1);
            self.entries.push_back(entry);
            galley
        });
        #[cfg(test)]
        if hit.is_some() {
            self.hits += 1;
        } else {
            self.misses += 1;
        }
        hit
    }

    fn insert(&mut self, key: PlainLinesGalleyKey, galley: Arc<Galley>) {
        if self.entries.len() >= PLAIN_LINES_GALLEY_CACHE_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back((key, galley));
    }
}

thread_local! {
    static TOAST_GALLEY_CACHE: RefCell<ToastGalleyCache> = RefCell::default();
    static PLAIN_LINES_GALLEY_CACHE: RefCell<PlainLinesGalleyCache> = RefCell::default();
}

fn color_bits(color: Color32) -> u32 {
    u32::from_le_bytes(color.to_array())
}

fn weight_id(weight: Weight) -> u8 {
    match weight {
        Weight::Regular => 0,
        Weight::Medium => 1,
        Weight::SemiBold => 2,
        Weight::Bold => 3,
    }
}

/// Fast check to skip `pulldown-cmark` for ordinary plain-text toasts.
fn has_toast_markdown(text: &str) -> bool {
    if text.bytes().any(|b| matches!(b, b'*' | b'_' | b'`' | b'~' | b'[' | b']' | b'#' | b'>' | b'\n' | b'\r' | b'|' | b'\\' | b'<')) {
        return true;
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("- ") || trimmed.starts_with("+ ") {
        return true;
    }
    let bytes = trimmed.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && matches!(bytes.get(digits), Some(b'.' | b')')) && bytes.get(digits + 1) == Some(&b' ')
}

struct ToastSpanBuilder {
    spans: Vec<ToastSpan>,
    pending_sep: Option<&'static str>,
    visible_chars: usize,
    truncated: bool,
}

impl ToastSpanBuilder {
    fn new() -> Self {
        Self {
            spans: Vec::new(),
            pending_sep: None,
            visible_chars: 0,
            truncated: false,
        }
    }

    fn set_sep(&mut self, sep: &'static str) {
        if self.spans.is_empty() || self.truncated {
            return;
        }
        // Prefer stronger structural separators (" · ", " | ") over plain space.
        self.pending_sep = match (self.pending_sep, sep) {
            (Some(" · " | " | "), " ") => self.pending_sep,
            _ => Some(sep),
        };
    }

    fn push_raw(&mut self, text: &str, style: ToastStyle) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else {
            self.spans.push(ToastSpan { text: text.to_owned(), style });
        }
    }

    fn ends_with_space(&self) -> bool {
        self.spans.last().is_some_and(|s| s.text.ends_with(' '))
    }

    fn push_text(&mut self, input: &str, style: ToastStyle) {
        if self.truncated {
            return;
        }
        let mut buf = String::new();
        let mut last_ws = self.spans.is_empty() || self.ends_with_space() || self.pending_sep.is_some();
        for ch in input.chars() {
            if ch.is_whitespace() {
                if !last_ws {
                    buf.push(' ');
                    last_ws = true;
                }
            } else {
                buf.push(ch);
                last_ws = false;
            }
        }
        if buf.is_empty() || (self.spans.is_empty() && buf.trim().is_empty()) {
            return;
        }
        if self.pending_sep.is_some() && buf.trim().is_empty() {
            return;
        }
        if let Some(sep) = self.pending_sep.take() {
            let trimmed_buf = buf.trim_start();
            if sep == " " {
                if !self.ends_with_space() {
                    let sep_style = if style.code { ToastStyle::default() } else { style };
                    self.push_raw(" ", sep_style);
                    self.visible_chars += 1;
                }
            } else {
                if let Some(last) = self.spans.last_mut() {
                    let before = last.text.len();
                    while last.text.ends_with(' ') {
                        last.text.pop();
                    }
                    self.visible_chars = self.visible_chars.saturating_sub(before - last.text.len());
                }
                self.push_raw(sep, ToastStyle::default());
                self.visible_chars += sep.chars().count();
            }
            if trimmed_buf.len() != buf.len() {
                buf = trimmed_buf.to_owned();
            }
        }
        let text = buf.as_str();
        let remaining = MAX_TOAST_VISIBLE_CHARS.saturating_sub(self.visible_chars);
        let count = text.chars().count();
        if count <= remaining {
            self.push_raw(text, style);
            self.visible_chars += count;
        } else {
            let take: String = text.chars().take(remaining).collect();
            self.push_raw(take.trim_end(), style);
            self.push_raw("…", ToastStyle::default());
            self.visible_chars = MAX_TOAST_VISIBLE_CHARS;
            self.truncated = true;
        }
    }

    fn finish(mut self) -> Vec<ToastSpan> {
        while let Some(last) = self.spans.last_mut() {
            let trimmed_len = last.text.trim_end().len();
            last.text.truncate(trimmed_len);
            if last.text.is_empty() {
                self.spans.pop();
            } else {
                break;
            }
        }
        if let Some(first) = self.spans.first_mut() {
            let trimmed = first.text.trim_start();
            if trimmed.len() != first.text.len() {
                first.text = trimmed.to_owned();
            }
        }
        self.spans.retain(|s| !s.text.is_empty());
        self.spans
    }
}

/// Parses inline markdown while flattening every block-level construct into compact single-line
/// runs so toasts cannot expand vertically with headings, fenced blocks, lists, images, or tables.
fn parse_toast_spans(input: &str) -> Vec<ToastSpan> {
    if input.is_empty() {
        return Vec::new();
    }
    if !has_toast_markdown(input) {
        let mut out = ToastSpanBuilder::new();
        out.push_text(input, ToastStyle::default());
        return out.finish();
    }
    let slice = &input[..input.floor_char_boundary(input.len().min(MAX_TOAST_MARKDOWN_BYTES))];
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(slice, opts);

    let mut out = ToastSpanBuilder::new();
    let mut bold_depth: usize = 0;
    let mut italic_depth: usize = 0;
    let mut strike_depth: usize = 0;
    let mut link_depth: usize = 0;
    let mut in_code_block = false;
    let mut code_buf = String::new();
    let mut list_items: Vec<usize> = Vec::new();
    let mut table_rows: usize = 0;
    let mut row_cells: usize = 0;

    let current_style = |bold: usize, italic: usize, strike: usize, link: usize, code: bool| ToastStyle {
        bold: bold > 0,
        italic: italic > 0,
        strike: strike > 0,
        code,
        link: link > 0,
    };

    for event in parser {
        if out.truncated {
            break;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { .. } | Tag::Paragraph | Tag::BlockQuote(_) => out.set_sep(" "),
                Tag::List(_) => {
                    out.set_sep(" ");
                    list_items.push(0);
                }
                Tag::Item => {
                    if let Some(count) = list_items.last_mut() {
                        *count += 1;
                        out.set_sep(if *count > 1 { " · " } else { " " });
                    } else {
                        out.set_sep(" ");
                    }
                }
                Tag::CodeBlock(_) => {
                    out.set_sep(" ");
                    in_code_block = true;
                    code_buf.clear();
                }
                Tag::Table(_) => {
                    out.set_sep(" ");
                    table_rows = 0;
                }
                Tag::TableHead | Tag::TableRow => {
                    if table_rows > 0 {
                        out.set_sep(" · ");
                    }
                    table_rows += 1;
                    row_cells = 0;
                }
                Tag::TableCell => {
                    if row_cells > 0 {
                        out.set_sep(" | ");
                    }
                    row_cells += 1;
                }
                Tag::Strong => bold_depth += 1,
                Tag::Emphasis => italic_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { .. } => link_depth += 1,
                Tag::Image { .. } => {}
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::BlockQuote(_) | TagEnd::Item => {
                    out.set_sep(" ");
                }
                TagEnd::List(_) => {
                    list_items.pop();
                    out.set_sep(" ");
                }
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    let trimmed = code_buf.trim();
                    if !trimmed.is_empty() {
                        out.push_text(trimmed, ToastStyle { code: true, ..ToastStyle::default() });
                    }
                    code_buf.clear();
                    out.set_sep(" ");
                }
                TagEnd::Table => out.set_sep(" "),
                TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                TagEnd::Link => link_depth = link_depth.saturating_sub(1),
                TagEnd::Image => {}
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block {
                    code_buf.push_str(&text);
                } else {
                    out.push_text(&text, current_style(bold_depth, italic_depth, strike_depth, link_depth, false));
                }
            }
            Event::Code(text) => {
                let style = current_style(bold_depth, italic_depth, strike_depth, link_depth, true);
                out.push_text(&text, style);
            }
            Event::InlineHtml(html) => {
                if in_code_block {
                    code_buf.push_str(&html);
                } else {
                    out.push_text(&html, current_style(bold_depth, italic_depth, strike_depth, link_depth, false));
                }
            }
            Event::Html(_) | Event::Rule => out.set_sep(" "),
            Event::SoftBreak | Event::HardBreak => {
                if in_code_block {
                    code_buf.push(' ');
                } else {
                    out.set_sep(" ");
                }
            }
            Event::TaskListMarker(_) | Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }
    if in_code_block {
        let trimmed = code_buf.trim();
        if !trimmed.is_empty() {
            out.push_text(trimmed, ToastStyle { code: true, ..ToastStyle::default() });
        }
    }
    out.finish()
}

/// Returns plain, single-line text with inline and block markdown markers removed for spoken
/// accessibility labels and desktop notifications.
pub(crate) fn plain_markdown_text(input: &str) -> String {
    if !has_toast_markdown(input) {
        return input.to_owned();
    }
    let spans = parse_toast_spans(input);
    let len = spans.iter().map(|s| s.text.len()).sum();
    let mut out = String::with_capacity(len);
    for span in spans {
        out.push_str(&span.text);
    }
    out
}

fn toast_plain_label(toast: &Toast) -> String {
    let title = plain_markdown_text(&toast.title);
    if toast.detail.is_empty() {
        return title;
    }
    let detail = plain_markdown_text(&toast.detail);
    if detail.is_empty() {
        title
    } else if title.is_empty() {
        detail
    } else {
        format!("{title}: {detail}")
    }
}

/// Collapses multi-line block markdown into a single line while preserving inline markers
/// (`**`, `*`, `` ` ``, `~~`, `[label](url)`) so toasts can style them compactly.
pub(crate) fn compact_markdown_preview(input: &str, max_bytes: usize) -> String {
    if !input.contains('\n') && !input.contains('\r') {
        return crate::display::single_line_summary(input, max_bytes);
    }
    let mut out = String::with_capacity(input.len().min(max_bytes));
    let mut in_fence = false;
    let mut fence_buf = String::new();
    let mut prev_list_item = false;
    let mut is_cut = false;
    let flush_fence = |out: &mut String, buf: &mut String| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            if !trimmed.contains('`') {
                out.push('`');
                out.push_str(trimmed);
                out.push('`');
            } else {
                out.push_str(trimmed);
            }
        }
        buf.clear();
    };
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            prev_list_item = false;
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            if in_fence {
                flush_fence(&mut out, &mut fence_buf);
            }
            in_fence = !in_fence;
            prev_list_item = false;
            continue;
        }
        if in_fence {
            if !fence_buf.is_empty() {
                fence_buf.push(' ');
            }
            fence_buf.push_str(line);
            if out.len() + fence_buf.len() >= max_bytes {
                flush_fence(&mut out, &mut fence_buf);
                is_cut = true;
                break;
            }
            continue;
        } else if is_markdown_rule_or_table_sep(line) {
            prev_list_item = false;
            continue;
        } else {
            let (content, is_list_item) = strip_leading_block_prefix(line);
            let content = content.trim();
            if content.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push_str(if is_list_item && prev_list_item { " · " } else { " " });
            }
            out.push_str(content);
            prev_list_item = is_list_item;
        }
        if out.len() >= max_bytes {
            is_cut = true;
            break;
        }
    }
    if in_fence {
        flush_fence(&mut out, &mut fence_buf);
    }
    let mut summary = crate::display::single_line_summary(&out, max_bytes);
    if is_cut && !summary.is_empty() && !summary.ends_with('…') {
        summary.push('…');
    }
    summary
}

fn is_markdown_rule_or_table_sep(line: &str) -> bool {
    let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() >= 3 && (chars.iter().all(|&c| c == '-') || chars.iter().all(|&c| c == '*') || chars.iter().all(|&c| c == '_')) {
        return true;
    }
    line.starts_with('|') && chars.iter().all(|c| matches!(c, '|' | '-' | ':'))
}

fn strip_leading_block_prefix(mut line: &str) -> (&str, bool) {
    while let Some(rest) = line.strip_prefix('>').map(str::trim_start) {
        line = rest;
    }
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
        return (line[hashes + 1..].trim_start(), false);
    }
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or_else(|| line.strip_prefix("+ ")) {
        let rest = rest
            .strip_prefix("[ ] ")
            .or_else(|| rest.strip_prefix("[x] "))
            .or_else(|| rest.strip_prefix("[X] "))
            .unwrap_or(rest);
        return (rest, true);
    }
    let bytes = line.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && matches!(bytes.get(digits), Some(b'.' | b')')) && bytes.get(digits + 1) == Some(&b' ') {
        return (line[digits + 2..].trim_start(), true);
    }
    (line, false)
}

fn toast_code_fill(p: &Palette) -> Color32 {
    if p.dark || p.glass.is_some() { p.surface3 } else { p.surface2 }
}

fn toast_layout_job(
    spans: &[ToastSpan],
    p: &Palette,
    base_weight: Weight,
    bold_weight: Weight,
    size: f32,
    base_color: Color32,
    bold_color: Color32,
    max_width: f32,
    max_rows: usize,
) -> LayoutJob {
    let px = ui_px(size);
    let lh = Some(crate::markdown::line_height(px, 1.4));
    let code_fill = toast_code_fill(p);
    let code_corner = CornerRadius::same(if p.win2k || p.nextstep { 0 } else { 3 });
    let link_color = p.accent_text();
    let link_underline = p.dimmed(link_color, 0.5);
    let mut job = LayoutJob::default();
    for span in spans {
        let s = span.style;
        let color = if s.link {
            link_color
        } else if s.code {
            p.foreground
        } else if s.bold {
            bold_color
        } else {
            base_color
        };
        let mut format = TextFormat {
            font_id: if s.code {
                crate::markdown::inline_code_font(px)
            } else if s.bold {
                bold_weight.font_id(px)
            } else {
                base_weight.font_id(px)
            },
            color,
            line_height: lh,
            italics: s.italic,
            strikethrough: if s.strike { Stroke::new(1.0, color) } else { Stroke::NONE },
            underline: if s.link { Stroke::new(1.0, link_underline) } else { Stroke::NONE },
            ..Default::default()
        };
        if s.code {
            format.background = code_fill;
            format.background_margin = Margin::symmetric(3, 0);
            format.background_corner_radius = code_corner;
            format.expand_bg = 0.0;
            format.valign = egui::Align::Center;
        }
        job.append(&span.text, 0.0, format);
    }
    job.wrap.max_width = max_width;
    job.wrap.max_rows = max_rows;
    job
}

/// Cached plain-text wrapped galley cut after `max_rows` lines.
pub(super) fn cached_lines_galley(
    ui: &Ui,
    text: &str,
    weight: Weight,
    size: f32,
    color: Color32,
    max_width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    let max_width_q = if max_width.is_finite() {
        (max_width.max(0.0) * 2.0).round() as u32
    } else {
        u32::MAX
    };
    let layout_width = if max_width_q == u32::MAX { f32::INFINITY } else { max_width_q as f32 * 0.5 };
    let key = PlainLinesGalleyKey {
        text: text.to_owned(),
        weight: weight_id(weight),
        size_bits: ui_px(size).to_bits(),
        color: color_bits(color),
        max_width_q,
        max_rows,
        ppp_bits,
        atlas_resets,
        ctx_uid,
    };
    if let Some(hit) = PLAIN_LINES_GALLEY_CACHE.with_borrow_mut(|cache| cache.get(&key)) {
        return hit;
    }
    let galley = lines_galley(ui, text, ui_font(weight, size), color, layout_width, max_rows);
    PLAIN_LINES_GALLEY_CACHE.with_borrow_mut(|cache| cache.insert(key, Arc::clone(&galley)));
    galley
}

/// `text` with its inline markdown styled and its blocks joined, in at most `rows` lines.
#[expect(clippy::too_many_arguments, reason = "every font, color and size of the text")]
pub(crate) fn note_galley(
    ui: &Ui,
    p: &Palette,
    text: &str,
    weight: Weight,
    size: f32,
    color: Color32,
    width: f32,
    rows: usize,
) -> Option<Arc<Galley>> {
    toast_markdown_galley(ui, p, text, weight, Weight::SemiBold, size, color, color, width, rows)
}

#[expect(clippy::too_many_arguments, reason = "keys every font, color, and layout input to the cached galley")]
fn toast_markdown_galley(
    ui: &Ui,
    p: &Palette,
    text: &str,
    base_weight: Weight,
    bold_weight: Weight,
    size: f32,
    base_color: Color32,
    bold_color: Color32,
    max_width: f32,
    max_rows: usize,
) -> Option<Arc<Galley>> {
    if text.is_empty() {
        return None;
    }
    if !has_toast_markdown(text) {
        return Some(cached_lines_galley(ui, text, base_weight, size, base_color, max_width, max_rows));
    }
    let (ppp_bits, atlas_resets) = frame_render_metrics(ui.ctx());
    let ctx_uid = frame_ctx_uid();
    let link_color = p.accent_text();
    let max_width_q = if max_width.is_finite() {
        (max_width.max(0.0) * 2.0).round() as u32
    } else {
        u32::MAX
    };
    let layout_width = if max_width_q == u32::MAX { f32::INFINITY } else { max_width_q as f32 * 0.5 };
    let key = ToastGalleyKey {
        text: text.to_owned(),
        base_weight: weight_id(base_weight),
        bold_weight: weight_id(bold_weight),
        size_bits: ui_px(size).to_bits(),
        base_color: color_bits(base_color),
        bold_color: color_bits(bold_color),
        code_fill: color_bits(toast_code_fill(p)),
        code_fg: color_bits(p.foreground),
        link_color: color_bits(link_color),
        link_underline: color_bits(p.dimmed(link_color, 0.5)),
        square_code: p.win2k || p.nextstep,
        max_width_q,
        max_rows,
        ppp_bits,
        atlas_resets,
        ctx_uid,
    };
    if let Some(hit) = TOAST_GALLEY_CACHE.with_borrow_mut(|cache| cache.get(&key)) {
        return Some(hit);
    }
    let spans = parse_toast_spans(text);
    if spans.is_empty() {
        return None;
    }
    let job = toast_layout_job(&spans, p, base_weight, bold_weight, size, base_color, bold_color, layout_width, max_rows);
    let mut galley = elided_galley(ui.painter(), job);
    crate::markdown::align_filled_rows(&mut galley);
    TOAST_GALLEY_CACHE.with_borrow_mut(|cache| cache.insert(key, Arc::clone(&galley)));
    Some(galley)
}

fn toast_area() -> egui::Id {
    egui::Id::unique("paseo_toast")
}

/// Where `show_toast` put the toast in this frame.
pub(super) fn toast_rect(ctx: &egui::Context, state: &AppState) -> Option<Rect> {
    state.toast.as_ref().and_then(|_| ctx.memory(|m| m.area_rect(toast_area())))
}

/// Shows the latest toast with its `pivot` at `anchor`. It stays while the pointer rests on it.
pub(super) fn show_toast(ctx: &egui::Context, state: &mut AppState, anchor: Pos2, pivot: Align2) {
    const FADE: f32 = 0.15;
    let bulk_undo = !state.sweep.bulk.offer.is_empty();
    let undoable = bulk_undo || state.toast_undo.is_some();
    // An open menu is in use, so the toast stays behind it.
    let is_behind = egui::Popup::is_any_open(ctx);
    let Some(toast) = &mut state.toast else {
        return;
    };
    let now = Instant::now();
    let place = ctx.memory(|m| m.area_rect(toast_area())).filter(|_| toast.appeared < now);
    let pointed = ctx.pointer_latest_pos().zip(place).is_some_and(|(at, place)| place.contains(at));
    if bulk_undo {
        toast.held = false;
    } else if pointed && !is_behind && (toast.held || now < toast.until) {
        toast.held = true;
    } else if std::mem::take(&mut toast.held) {
        toast.until = toast.until.max(now + Duration::from_secs(2));
    }
    if !toast.held && now >= toast.until {
        state.toast = None;
        state.toast_undo = None;
        state.sweep.bulk.offer.clear();
        return;
    }
    let remaining = if toast.held { f32::INFINITY } else { (toast.until - now).as_secs_f32() };
    let fade_in = |since: Instant| (now.saturating_duration_since(since).as_secs_f32() / FADE).min(1.0);
    let (opacity, content) = if motion::is_on() {
        (fade_in(toast.appeared).min(remaining / FADE).min(1.0), fade_in(toast.since))
    } else {
        (1.0, 1.0)
    };
    if opacity.min(content) < 1.0 {
        crate::render_cache::mark_dynamic_animation();
        ctx.request_repaint();
    } else if !toast.held {
        let wait = if motion::is_on() { (remaining - FADE).max(0.0) } else { remaining.max(0.0) };
        ctx.request_repaint_after(Duration::from_secs_f32(wait));
    }
    let p = state.palette;
    let anim_time = state.anim_time();
    let Some(toast) = &state.toast else {
        return;
    };
    let is_problem = matches!(toast.kind, Kind::Warning | Kind::Failed);
    let (icon, tone) = look(toast.kind);
    let actionable = toast.open_manager.is_some() || toast.open_alert.is_some();
    let (mut undo, mut dismiss, mut open) = (false, false, false);
    egui::Area::new(toast_area())
        .order(if is_behind { egui::Order::Middle } else { egui::Order::Tooltip })
        .interactable(undoable || is_problem || actionable)
        .pivot(pivot)
        .fixed_pos(anchor)
        .show(ctx, |ui| {
            ui.set_opacity(opacity);
            let right = if undoable || is_problem { 7 } else { 14 };
            let card = show_card(ui, &p, is_problem.then_some(tone), right, |ui| {
                ui.set_opacity(opacity * (0.3 + 0.7 * content));
                let button = TextButton::new(ButtonKind::Secondary, "Undo");
                let undo_width = if undoable { button.width(ui) } else { 0.0 };
                let buttons = match (undoable, is_problem) {
                    (true, _) => TOAST_GAP + undo_width,
                    (_, true) => 6.0 + 24.0,
                    _ => 0.0,
                };
                // Its icon, its buttons and the space beside it take the rest.
                let half = (anchor.x - ctx.content_rect().left()).min(ctx.content_rect().right() - anchor.x);
                let overhead = (f32::from(TOAST_LEFT) + MARK + buttons + f32::from(right) + 16.0).max(110.0);
                let room = (2.0 * half - overhead).min(TOAST_WIDTH).max(80.0);
                let title = toast_markdown_galley(
                    ui,
                    &p,
                    &toast.title,
                    Weight::Medium,
                    Weight::Bold,
                    13.0,
                    p.foreground,
                    p.foreground,
                    room,
                    TOAST_TITLE_MAX_LINES,
                );
                let detail = toast_markdown_galley(
                    ui,
                    &p,
                    &toast.detail,
                    Weight::Regular,
                    Weight::SemiBold,
                    12.5,
                    p.foreground_muted,
                    p.foreground,
                    room,
                    if actionable { TOAST_ACTION_DETAIL_MAX_LINES } else { TOAST_DETAIL_MAX_LINES },
                );
                let share = toast.share.map(|share| if share.is_nan() { 0.0 } else { share.clamp(0.0, 1.0) });
                let done = share.map(|share| format!("{}%", (share * 100.0).round()));
                // As wide as the last one, or the toast would grow while it counts.
                let percent = |text: &str| cached_no_wrap_galley(ui.painter(), text, ui_font(Weight::Regular, 12.5), p.foreground_muted);
                let count = done.as_deref().map(|text| (percent(text), percent("100%").size().x));

                let is_classic = p.classic_controls();
                let bar_height = if is_classic { 8.0 } else { 4.0 };

                let row = title
                    .as_ref()
                    .or(detail.as_ref())
                    .and_then(|g| g.rows.first())
                    .map_or_else(|| ui_row(18.0), |row| row.size.y);
                let mut text = title.as_ref().map_or(Vec2::ZERO, |g| g.size());
                if let Some(detail) = &detail {
                    let gap = if title.is_some() { 2.0 } else { 0.0 };
                    text = Vec2::new(text.x.max(detail.size().x), text.y + gap + detail.size().y);
                }
                if let Some((_, width)) = &count {
                    text = Vec2::new((text.x + TOAST_GAP + width).max(220.0), text.y + 5.0 + bar_height);
                }
                let content_h = if text.y > 0.0 { text.y } else { 22.0 };
                let height = if undoable { content_h.max(ui_row(CONTROL_HEIGHT) - 6.0) } else { content_h };
                let (rect, _) = ui.allocate_exact_size(Vec2::new(MARK + text.x + buttons, height), Sense::hover());
                let left = rect.left() + MARK;
                let mut top = (rect.center().y - text.y * 0.5).round();
                let first = top + row * 0.5;
                let dismiss_center = Pos2::new(rect.right() - 12.0, first);
                let dismiss_rect = Rect::from_center_size(dismiss_center, Vec2::splat(24.0));
                let over_dismiss = is_problem && !undoable && ui.rect_contains_pointer(dismiss_rect);
                if actionable {
                    let hit = rect + egui::Margin { left: TOAST_LEFT, right, top: TOAST_PAD, bottom: TOAST_PAD };
                    let action = ui.interact(hit, ui.scope_id().with("open_manager"), Sense::click());
                    crate::render_cache::record_widget(&action);
                    action.widget_info(|| egui::WidgetInfo::labeled(
                        Role::Button, ui.is_enabled(), format!("{}. {}", if toast.open_alert.is_some() { "Open bug report or agent chat" } else { "Open Manager chat" }, toast_plain_label(toast)),
                    ));
                    let hot = (action.contains_pointer() && !over_dismiss) || action.has_focus();
                    let pressed = action.is_pointer_button_down_on() && action.contains_pointer() && !over_dismiss;
                    paint_card_interaction(ui, &p, action.id, hit.shrink(1.0), hot, pressed);
                    paint_focus_ring(ui, &p, hit.shrink(3.0), &action);
                    let action = if over_dismiss { action } else { action.on_hover_cursor(egui::CursorIcon::PointingHand) };
                    open = action.clicked() && !over_dismiss;
                    if is_problem && !undoable && action.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        dismiss = true;
                    }
                }

                paint_mark(ui, &p, Pos2::new(rect.left() + 11.0, first), toast.kind, icon, anim_time);
                let mut show_text = |pos, galley| {
                    if actionable {
                        ui.painter().galley(pos, galley, p.foreground);
                    } else {
                        label_at(ui, pos, galley);
                    }
                };
                let had_title = title.is_some();
                if let Some(title) = title {
                    let end = title.size().y;
                    show_text(Pos2::new(left, top), title);
                    top += end;
                }
                if let Some(detail) = detail {
                    let gap = if had_title { 2.0 } else { 0.0 };
                    let end = detail.size().y;
                    show_text(Pos2::new(left, top + gap), detail);
                    top += gap + end;
                }
                if let Some(((count, width), share)) = count.zip(share) {
                    let at = Pos2::new(left + text.x - width, row_galley_top(ui.painter(), first, &count));
                    ui.painter().galley(at, count, p.foreground_muted);
                    let bar = Rect::from_min_size(Pos2::new(left, top + 5.0), Vec2::new(text.x, bar_height));
                    paint_meter(ui, &p, bar, share, tone.fill(&p));
                }
                if undoable {
                    let at = Rect::from_center_size(
                        Pos2::new(rect.right() - undo_width * 0.5, rect.center().y),
                        Vec2::new(undo_width, ui_row(CONTROL_HEIGHT)),
                    );
                    let mut place = ui.new_child(egui::UiBuilder::new().max_rect(at));
                    undo = button.show(&mut place, &p).clicked();
                } else if is_problem {
                    let id = ui.scope_id().with("dismiss");
                    dismiss |= IconButton::new(Icon::X, "Dismiss").small().show_at(ui, &p, dismiss_center, id).clicked();
                }
            });
            // Read out when it appears, a problem at once.
            ctx.accesskit_node_builder(card.id, |node| {
                node.set_role(if is_problem { Role::Alert } else { Role::Status });
                node.set_live(if is_problem { Live::Assertive } else { Live::Polite });
                node.set_label(toast_plain_label(toast));
            });
        });
    if dismiss {
        state.toast = None;
        state.toast_undo = None;
        state.sweep.bulk.offer.clear();
    } else if open {
        if let Some(toast) = state.toast.take() {
            if let Some(target) = toast.open_alert {
                state.open_alert(target, None, ctx);
            } else if let Some(target) = toast.open_manager {
                state.open_manager_notice(target);
            }
        }
    }
    if undo {
        if bulk_undo {
            let ids = std::mem::take(&mut state.sweep.bulk.offer);
            state.send_bulk_archive(ids, true);
        } else if let Some(workspace_id) = state.toast_undo.take() {
            state.undo_archive(workspace_id);
        }
    }
}

pub(super) fn toast_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.macos9 {
        CornerRadius::same(crate::macos9::RADIUS)
    } else if p.winxp {
        CornerRadius::same(6)
    } else {
        CornerRadius::same(10)
    }
}

/// Paints hover, focus, and pressed states inside a clickable toast or update notice card.
pub(super) fn paint_card_interaction(
    ui: &Ui,
    p: &Palette,
    id: egui::Id,
    inner: Rect,
    hot: bool,
    pressed: bool,
) {
    let radius = toast_radius(p);
    if pressed && p.high_contrast {
        ui.painter().rect_filled(inner, radius, selected_fill(p));
        return;
    }
    paint_hover(ui, p, id, inner, radius, hot);
    if pressed && !p.win2k && !p.winxp {
        ui.painter().rect_filled(inner, radius, hover_fill(p));
    }
}

fn look(kind: Kind) -> (Icon, Tone) {
    match kind {
        Kind::Note => (Icon::Info, Tone::Info),
        Kind::Done => (Icon::Check, Tone::Success),
        Kind::Working => (Icon::Hourglass, Tone::Info),
        Kind::Warning => (Icon::TriangleAlert, Tone::Warning),
        Kind::Failed => (Icon::CircleAlert, Tone::Danger),
    }
}

/// The edge of a card that tells of a problem.
pub(super) fn problem_tone(kind: Kind) -> Option<Tone> {
    matches!(kind, Kind::Warning | Kind::Failed).then(|| look(kind).1)
}

/// The icon of a toast on its disc, or a spinner while something runs.
pub(super) fn paint_mark(ui: &Ui, p: &Palette, center: Pos2, kind: Kind, icon: Icon, anim_time: f64) {
    let tone = look(kind).1;
    paint_disc(ui, p, center, tone);
    match kind {
        Kind::Working if motion::is_on() => paint_spinner(ui.painter(), center, 5.5, tone.color(p), anim_time),
        Kind::Working => paint_waiting_ring(ui.painter(), center, 5.5, tone.color(p)),
        _ => paint_icon(ui, icon, center, if p.classic_controls() { 16.0 } else { 14.0 }, tone.color(p)),
    }
}

/// The empty card of a toast, its edge in the color of a problem.
pub(super) fn card_frame(ui: &Ui, p: &Palette, problem: Option<Tone>) -> egui::Frame {
    // White on the page of a light theme, and raised above that of a dark one.
    let surface = if p.dark || p.glass.is_some() { p.surface2 } else { p.surface0 };
    let (fill, edge) = if p.win2k {
        // Behind a menu it would lose the look that Windows 2000 gives to the topmost layer.
        (win2k::INFO, p.foreground)
    } else if p.winxp {
        (winxp::INFO, winxp::BORDER_DARK)
    } else if let Some(tone) = problem.filter(|_| !p.macos9 && !p.nextstep) {
        let edge = if p.eink {
            tone.color(p)
        } else {
            surface.blend(p.dimmed(tone.fill(p), 0.4))
        };
        (surface, edge)
    } else {
        (surface, surface.blend(p.border_accent))
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
        .corner_radius(toast_radius(p))
        .shadow(p.shadow(ui.visuals().popup_shadow))
}

/// The shine of the glass themes on the card of a toast.
pub(super) fn paint_card_glass(ui: &Ui, p: &Palette, rect: Rect) {
    if let Some(g) = p.glass {
        glass::paint_glass_overlay_chrome(ui.painter(), rect, f32::from(toast_radius(p).nw), g, 0.9);
    }
}

/// The card of a toast around `content`.
fn show_card(ui: &mut Ui, p: &Palette, problem: Option<Tone>, right: i8, content: impl FnOnce(&mut Ui)) -> Response {
    let card = card_frame(ui, p, problem)
        .inner_margin(egui::Margin { left: TOAST_LEFT, right, top: TOAST_PAD, bottom: TOAST_PAD })
        .show(ui, content)
        .response;
    paint_card_glass(ui, p, card.rect);
    card
}

/// The disc behind the icon of a toast. The classic themes have none.
fn paint_disc(ui: &Ui, p: &Palette, center: Pos2, tone: Tone) {
    if !p.classic_controls() {
        ui.painter().circle_filled(center, 11.0, tone.badge_fill(p));
        if p.high_contrast {
            ui.painter().circle_stroke(center, 11.0, Stroke::new(1.0, tone.color(p)));
        }
    }
}

/// Shows the first keys of a shortcut while it waits for the next ones.
pub(super) fn show_chord_indicator(ctx: &egui::Context, state: &AppState, anchor: Pos2) {
    let Some(keys) = state.chord_state.pending_keys() else {
        return;
    };
    let p = state.palette;
    let is_behind = egui::Popup::is_any_open(ctx);
    let toast = ctx.memory(|m| m.area_rect(toast_area())).filter(|_| state.toast.is_some());
    let mut pos = toast.map_or(anchor, |toast| Pos2::new(anchor.x, toast.top() - 8.0));
    pos.y = pos.y.max(ctx.content_rect().top() + 48.0);
    egui::Area::new(egui::Id::unique("paseo_chord_indicator"))
        .order(if is_behind { egui::Order::Middle } else { egui::Order::Tooltip })
        .interactable(false)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let card = show_card(ui, &p, None, 14, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (mark, _) = ui.allocate_exact_size(Vec2::splat(ui_row(22.0)), Sense::hover());
                    paint_disc(ui, &p, mark.center(), Tone::Info);
                    let size = if p.classic_controls() { 16.0 } else { 14.0 };
                    paint_icon(ui, Icon::KeyRound, mark.center(), size, Tone::Info.color(&p));
                    key_cap(ui, &p, &keys);
                    let prompt = cached_no_wrap_galley(
                        ui.painter(),
                        "Waiting for next key…",
                        ui_font(Weight::Medium, 13.0),
                        p.foreground,
                    );
                    let cancel = cached_no_wrap_galley(
                        ui.painter(),
                        "Esc to cancel",
                        ui_font(Weight::Regular, 12.0),
                        p.foreground_muted,
                    );
                    ui.add(egui::Label::new(prompt).selectable(false));
                    ui.add(egui::Label::new(cancel).selectable(false));
                });
            });
            ctx.accesskit_node_builder(card.id, |node| {
                node.set_role(Role::Status);
                node.set_live(Live::Polite);
                node.set_label(format!("{keys}. Waiting for next key. Esc to cancel"));
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toast::Toast;
    use crate::ui::tests::test_ctx_and_state;

    struct Seen {
        texts: Vec<(String, Rect)>,
        spoken: Vec<(Role, Option<Live>, String)>,
    }

    impl Seen {
        fn at(&self, text: &str) -> Rect {
            let found = self.texts.iter().find(|(shown, _)| shown == text);
            found.unwrap_or_else(|| panic!("no {text:?} in {:?}", self.texts)).1
        }
    }

    fn frame(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Seen {
        frame_at(ctx, state, 450.0, events)
    }

    fn frame_at(ctx: &egui::Context, state: &mut AppState, x: f32, events: Vec<egui::Event>) -> Seen {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            show_toast(ui.ctx(), state, Pos2::new(x, 500.0), Align2::CENTER_BOTTOM);
        });
        let texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
            _ => None,
        });
        let texts = texts.collect();
        let nodes = out.platform_output.accesskit_update.take().map(|update| update.nodes).unwrap_or_default();
        let spoken = nodes.iter().filter_map(|(_, node)| Some((node.role(), node.live(), node.label()?.to_owned())));
        let spoken = spoken.collect();
        out.drop_without_applying_deltas();
        Seen { texts, spoken }
    }

    #[test]
    fn bug_toast_click_opens_its_report_and_dismisses_the_card() {
        let (ctx, mut state) = test_ctx_and_state();
        state.plugin_alert("bug:42".into(), crate::alerts::AlertTarget::BugReport("42".into()),
            "A bug report stopped".into(), "Connection failed".into(), false);
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![]);
        let pos = ctx.memory(|m| m.area_rect(toast_area())).unwrap().center();
        let click = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(pos), click(true)]);
        frame(&ctx, &mut state, vec![click(false)]);
        assert!(state.toast.is_none());
        assert_eq!(state.bug_reports.open_case.as_deref(), Some("42"));
    }

    #[test]
    fn manager_toast_click_opens_the_reply_and_dismisses_the_card() {
        use crate::client::{LiveItem, TurnOutcome};
        use crate::protocol::TimelineItem;
        use crate::state::{ActiveView, AgentTimeline};

        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        let agent = "agent-0";
        let stamp = "2026-12-30T05:00:00Z";
        state.config.manager_pinned = true;
        state.config.manager_name = "Office".into();
        state.manager.agent_id = Some(agent.into());
        state.active_view = ActiveView::Settings;
        state.track_manager_prompt(agent, "message");
        let prompt = TimelineItem::UserMessage {
            text: "Send an update".into(),
            message_id: None,
            client_message_id: Some("message".into()),
            images: Vec::new(),
        };
        let reply = TimelineItem::AssistantMessage {
            text: "The report is ready. I checked it twice.".into(),
            message_id: Some("reply".into()),
        };
        for item in [prompt, reply.clone()] {
            state.observe_manager_timeline(agent, &LiveItem::new(item, stamp.into(), None));
        }
        let mut timeline = AgentTimeline::new(agent);
        timeline.loaded = true;
        timeline.push_item(reply, stamp, Some(1));
        let row = timeline.rows[0].id;
        timeline.push_item(TimelineItem::AssistantMessage {
            text: "This later message should stay below the target.".into(),
            message_id: Some("later".into()),
        }, stamp, Some(2));
        state.timelines.insert(agent.into(), timeline);
        let input = egui::RawInput { focused: true, ..Default::default() };
        ctx.run_ui(input, |ui| state.manager_turn_ended(ui.ctx(), agent, TurnOutcome::Completed))
            .drop_without_applying_deltas();

        frame(&ctx, &mut state, vec![]);
        let seen = frame(&ctx, &mut state, vec![]);
        seen.at("Office replied");
        // All of the card reacts, up to its edge.
        let pos = ctx.memory(|m| m.area_rect(toast_area())).unwrap().left_top() + Vec2::new(12.0, 4.0);
        assert!(seen.spoken.iter().any(|(role, _, label)| {
            *role == Role::Button && label == "Open Manager chat. Office replied: The report is ready"
        }));
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(pos), click(true)]);
        frame(&ctx, &mut state, vec![click(false)]);
        assert!(state.toast.is_none());
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert_eq!(state.selected_agent_id.as_deref(), Some(agent));
        assert_eq!(state.pending_timeline_jump, Some((agent.into(), row)));
    }

    fn run_out(state: &mut AppState) {
        state.toast.as_mut().unwrap().until = Instant::now();
    }

    #[test]
    fn a_problem_is_read_out_with_its_reason_and_can_be_dismissed() {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        state.show_toast(Toast::failed("Project not removed").detail("the folder is busy"));
        frame(&ctx, &mut state, vec![]);
        let seen = frame(&ctx, &mut state, vec![]);
        let (title, detail) = (seen.at("Project not removed"), seen.at("The folder is busy"));
        assert!(title.bottom() <= detail.top() + 3.0 && (title.left() - detail.left()).abs() < 2.0, "{title:?} {detail:?}");
        let text = "Project not removed: The folder is busy".to_owned();
        assert!(seen.spoken.contains(&(Role::Alert, Some(Live::Assertive), text)), "{:?}", seen.spoken);

        let place = ctx.memory(|m| m.area_rect(toast_area())).unwrap();
        let close = Pos2::new(place.right() - 19.0, title.center().y);
        let button = |pressed| egui::Event::PointerButton {
            pos: close,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(close), button(true)]);
        frame(&ctx, &mut state, vec![button(false)]);
        assert!(state.toast.is_none());
    }

    #[test]
    fn a_toast_stays_while_the_pointer_rests_on_it() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::done("Copied link"));
        frame(&ctx, &mut state, vec![]);
        let at = frame(&ctx, &mut state, vec![]).at("Copied link").center();
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(at)]);
        run_out(&mut state);
        frame(&ctx, &mut state, vec![]);
        assert!(state.toast.is_some());

        // It does not go at once when the pointer leaves.
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(Pos2::new(5.0, 5.0))]);
        assert!(state.toast.is_some());
        run_out(&mut state);
        frame(&ctx, &mut state, vec![]);
        assert!(state.toast.is_none());
    }

    #[test]
    fn a_toast_keeps_its_width_while_it_counts() {
        let (ctx, mut state) = test_ctx_and_state();
        let mut width = |share| {
            state.show_toast(Toast::working("Uploading a-long-name-of-a-picture.png").share(share));
            frame(&ctx, &mut state, vec![]);
            frame(&ctx, &mut state, vec![]).at(&format!("{}%", share * 100.0));
            ctx.memory(|m| m.area_rect(toast_area())).unwrap().width()
        };
        assert_eq!(width(0.04), width(1.0));
    }

    #[test]
    fn a_long_reason_wraps_and_is_cut() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::failed("Workspace not archived").detail("some words of a reason ".repeat(80)));
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![]);
        let place = ctx.memory(|m| m.area_rect(toast_area())).unwrap();
        assert!(place.width() <= TOAST_WIDTH + 80.0 && place.height() < 160.0, "{place:?}");
    }

    #[test]
    fn a_toast_keeps_away_from_a_near_edge_of_the_window() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::failed("Workspace not archived").detail("some words of a reason ".repeat(80)));
        for x in [160.0, 740.0] {
            frame_at(&ctx, &mut state, x, vec![]);
            frame_at(&ctx, &mut state, x, vec![]);
            let place = ctx.memory(|m| m.area_rect(toast_area())).unwrap();
            assert!(place.left() >= 8.0 && place.right() <= 892.0, "{place:?}");
        }
    }

    fn galleys(ctx: &egui::Context, state: &mut AppState) -> Vec<Arc<Galley>> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
        let input = egui::RawInput { screen_rect, ..Default::default() };
        let out = ctx.run_ui(input, |ui| {
            show_toast(ui.ctx(), state, Pos2::new(450.0, 500.0), Align2::CENTER_BOTTOM);
        });
        let found = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(Arc::clone(&text.galley)),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        found
    }

    fn section_slice<'a>(galley: &'a Galley, idx: usize) -> (&'a str, &'a TextFormat) {
        let section = &galley.job.sections[idx];
        (&galley.job.text[section.byte_range.start.0..section.byte_range.end.0], &section.format)
    }

    #[test]
    fn inline_markdown_bold_renders_without_literal_stars_and_cleans_spoken_label() {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        let raw = "**Octobop**, with a built-in assistant called **Inky**";
        state.show_toast(Toast::done("Tally replied").detail(raw));
        frame(&ctx, &mut state, vec![]);
        let seen = frame(&ctx, &mut state, vec![]);
        let found = galleys(&ctx, &mut state);
        let detail = found
            .iter()
            .find(|g| g.text().contains("Octobop"))
            .unwrap_or_else(|| panic!("no detail galley in {found:?}"));
        assert_eq!(detail.text(), "Octobop, with a built-in assistant called Inky");
        assert!(!detail.text().contains('*'));
        assert_eq!(detail.job.sections.len(), 3);
        let (s0, f0) = section_slice(detail, 0);
        let (s1, f1) = section_slice(detail, 1);
        let (s2, f2) = section_slice(detail, 2);
        assert_eq!(s0, "Octobop");
        assert_eq!(s1, ", with a built-in assistant called ");
        assert_eq!(s2, "Inky");
        assert_eq!(f0.font_id, ui_font(Weight::SemiBold, 12.5));
        assert_eq!(f0.color, state.palette.foreground);
        assert_eq!(f1.font_id, ui_font(Weight::Regular, 12.5));
        assert_eq!(f1.color, state.palette.foreground_muted);
        assert_eq!(f2.font_id, ui_font(Weight::SemiBold, 12.5));
        assert_eq!(f2.color, state.palette.foreground);
        assert!(seen.spoken.iter().any(|(_, _, label)| {
            label == "Tally replied: Octobop, with a built-in assistant called Inky"
        }), "{:?}", seen.spoken);
    }

    #[test]
    fn inline_markdown_formats_bold_italic_code_strike_and_links() {
        let (ctx, mut state) = test_ctx_and_state();
        let raw = "__bold__ *it* _em_ `cargo test` ~~old~~ [the docs](https://example.com/guide)";
        state.show_toast(Toast::note("Hint").detail(raw));
        galleys(&ctx, &mut state);
        let found = galleys(&ctx, &mut state);
        let detail = found.iter().find(|g| g.text().contains("cargo test")).unwrap();
        assert_eq!(detail.text(), "bold it em cargo test old the docs");
        for bad in ["__", "*", "`", "~~", "[", "]", "https://"] {
            assert!(!detail.text().contains(bad), "unexpected {bad:?} in {:?}", detail.text());
        }
        let find_fmt = |needle: &str| {
            detail
                .job
                .sections
                .iter()
                .find(|sec| &detail.job.text[sec.byte_range.start.0..sec.byte_range.end.0] == needle)
                .map(|sec| &sec.format)
                .unwrap_or_else(|| panic!("no section {needle:?} in {:?}", detail.job.sections))
        };
        let bold_fmt = find_fmt("bold");
        let it_fmt = find_fmt("it");
        let em_fmt = find_fmt("em");
        let code_fmt = find_fmt("cargo test");
        let strike_fmt = find_fmt("old");
        let link_fmt = find_fmt("the docs");
        assert_eq!(bold_fmt.font_id, ui_font(Weight::SemiBold, 12.5));
        assert!(it_fmt.italics);
        assert!(em_fmt.italics);
        assert_eq!(code_fmt.font_id, crate::markdown::inline_code_font(ui_px(12.5)));
        assert_eq!(code_fmt.background, toast_code_fill(&state.palette));
        assert_eq!(code_fmt.line_height, bold_fmt.line_height);
        assert_ne!(strike_fmt.strikethrough, Stroke::NONE);
        assert_eq!(link_fmt.color, state.palette.accent_text());
        assert_ne!(link_fmt.underline, Stroke::NONE);
    }

    #[test]
    fn inline_markdown_preserves_inline_code_line_height() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::note("Hint").detail("Plain text line"));
        galleys(&ctx, &mut state);
        galleys(&ctx, &mut state);
        let plain_height = ctx.memory(|m| m.area_rect(toast_area())).unwrap().height();

        state.show_toast(Toast::note("Hint").detail("Run `cargo check` now"));
        galleys(&ctx, &mut state);
        galleys(&ctx, &mut state);
        let code_height = ctx.memory(|m| m.area_rect(toast_area())).unwrap().height();
        assert_eq!(plain_height, code_height);
    }

    #[test]
    fn inline_markdown_leaves_snake_case_arithmetic_and_unclosed_markers_intact() {
        let input = "Check foo_bar_baz and 2 * 3 * 4 with **unclosed and __also_open";
        assert_eq!(plain_markdown_text(input), input);
        let spans = parse_toast_spans(input);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, input);
        assert_eq!(spans[0].style, ToastStyle::default());
        assert_eq!(plain_markdown_text("foo__bar__baz"), "foo__bar__baz");
        assert_eq!(plain_markdown_text("2 * 3"), "2 * 3");
    }

    #[test]
    fn block_markdown_is_flattened_and_stays_within_compact_toast_height() {
        let (ctx, mut state) = test_ctx_and_state();
        let huge = "\
# Massive Heading That Should Flatten

> Quoted line with extra context

- First bullet item
- **Second** bullet item
- [x] Third task item

```rust
fn main() {
    let a = 1;
    let b = 2;
    println!(\"{} {}\", a, b);
}
```

![huge banner](https://example.com/banner.png)

| Column One | Column Two |
| --- | --- |
| Alpha | Beta |
| Gamma | Delta |

---

And even more text repeated many times.\n\n".repeat(10);
        let plain = plain_markdown_text(&huge);
        assert!(!plain.contains('\n'));
        assert!(!plain.contains("```"));
        assert!(!plain.contains("# "));
        assert!(!plain.contains("https://example.com/banner.png"));
        assert!(!plain.contains("---"));
        assert!(plain.contains("Massive Heading That Should Flatten"));
        assert!(plain.contains("Second"));
        assert!(plain.contains("huge banner"));
        assert!(plain.contains("Alpha | Beta"));

        state.show_toast(Toast::done("Big reply").detail(huge));
        galleys(&ctx, &mut state);
        galleys(&ctx, &mut state);
        let place = ctx.memory(|m| m.area_rect(toast_area())).unwrap();
        assert!(place.width() <= TOAST_WIDTH + 80.0, "{place:?}");
        assert!(place.height() < 160.0, "toast grew too tall: {place:?}");
    }

    #[test]
    fn compact_markdown_preview_preserves_inline_styles_across_blocks() {
        let reply = "# Status\n\n- **Octobop** is ready\n- Run `cargo test`\n\n```rust\nfn main() {}\n```";
        let preview = compact_markdown_preview(reply, 140);
        assert!(!preview.contains('\n'));
        assert!(!preview.contains("# "));
        assert!(!preview.contains("```"));
        assert!(preview.contains("**Octobop** is ready · Run `cargo test`"));
        assert!(preview.contains("`fn main() {}`"));
        assert_eq!(
            plain_markdown_text(&preview),
            "Status Octobop is ready · Run cargo test fn main() {}"
        );
    }

    #[test]
    fn toast_markdown_galley_cache_hits_and_keys_theme_and_width() {
        let (ctx, mut state) = test_ctx_and_state();
        TOAST_GALLEY_CACHE.with_borrow_mut(|c| {
            c.entries.clear();
            c.hits = 0;
            c.misses = 0;
        });
        state.show_toast(Toast::done("Tally replied").detail("**Octobop** and **Inky**"));
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits1, misses1) = TOAST_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits1, misses1), (0, 1));

        // Same inputs hit cache on next frame.
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits2, misses2) = TOAST_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits2, misses2), (1, 1));

        // Changing palette invalidates the cached galley.
        state.palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits3, misses3) = TOAST_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits3, misses3), (1, 2));

        // Changing available width near window edge invalidates the cached galley.
        frame_at(&ctx, &mut state, 160.0, vec![]);
        let (hits4, misses4) = TOAST_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits4, misses4), (1, 3));
    }

    #[test]
    fn plain_lines_galley_cache_hits_invalidates_and_stays_bounded() {
        let (ctx, mut state) = test_ctx_and_state();
        PLAIN_LINES_GALLEY_CACHE.with_borrow_mut(|c| {
            c.entries.clear();
            c.hits = 0;
            c.misses = 0;
        });
        state.show_toast(Toast::done("Copied link").detail("Ready to paste"));
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits1, misses1) = PLAIN_LINES_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits1, misses1), (0, 2));

        // Second frame hits for both title and detail.
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits2, misses2) = PLAIN_LINES_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits2, misses2), (2, 2));

        // Theme change invalidates cached plain galleys.
        state.palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        frame_at(&ctx, &mut state, 450.0, vec![]);
        let (hits3, misses3) = PLAIN_LINES_GALLEY_CACHE.with_borrow(|c| (c.hits, c.misses));
        assert_eq!((hits3, misses3), (2, 4));

        // Eviction respects the cache bound.
        for i in 0..(PLAIN_LINES_GALLEY_CACHE_CAP + 12) {
            state.show_toast(Toast::note(format!("Toast number {i}")));
            frame_at(&ctx, &mut state, 450.0, vec![]);
        }
        let len = PLAIN_LINES_GALLEY_CACHE.with_borrow(|c| c.entries.len());
        assert_eq!(len, PLAIN_LINES_GALLEY_CACHE_CAP);
    }

    #[test]
    fn progress_bar_renders_below_detail_without_overlapping() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::working("Uploading bundle").detail("Part 2 of 4").share(0.5));
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
        let run = |state: &mut AppState| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                show_toast(ui.ctx(), state, Pos2::new(450.0, 500.0), Align2::CENTER_BOTTOM);
            });
            let shapes = std::mem::take(&mut out.shapes);
            out.drop_without_applying_deltas();
            shapes
        };
        run(&mut state);
        let shapes = run(&mut state);
        let detail_rect = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == "Part 2 of 4" => Some(text.visual_bounding_rect()),
                _ => None,
            })
            .expect("detail text");
        let bar_rect = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if (r.rect.height() - 4.0).abs() < 0.5 && r.rect.width() >= 100.0 => Some(r.rect),
                _ => None,
            })
            .expect("progress meter bar");
        assert!(
            bar_rect.top() >= detail_rect.bottom(),
            "meter {bar_rect:?} overlaps detail {detail_rect:?}"
        );
    }

    #[test]
    fn detail_only_toast_spoken_label_has_no_leading_colon() {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        state.show_toast(Toast::warning("").detail("the daemon is busy."));
        frame(&ctx, &mut state, vec![]);
        let seen = frame(&ctx, &mut state, vec![]);
        assert!(
            seen.spoken.contains(&(Role::Alert, Some(Live::Assertive), "The daemon is busy".into())),
            "{:?}",
            seen.spoken
        );
    }

    #[test]
    fn expiring_undo_toast_clears_toast_undo() {
        let (ctx, mut state) = test_ctx_and_state();
        state.show_toast(Toast::done("Archived workspace"));
        state.toast_undo = Some("ws-1".into());
        frame(&ctx, &mut state, vec![]);
        run_out(&mut state);
        frame(&ctx, &mut state, vec![]);
        assert!(state.toast.is_none());
        assert_eq!(state.toast_undo, None);
    }

    #[test]
    fn actionable_problem_toast_dismiss_button_dismisses_without_opening_manager() {
        use crate::client::TurnOutcome;
        use crate::state::ActiveView;

        let (ctx, mut state) = test_ctx_and_state();
        let agent = "agent-0";
        state.config.manager_pinned = true;
        state.config.manager_name = "Office".into();
        state.manager.agent_id = Some(agent.into());
        state.active_view = ActiveView::Settings;
        let input = egui::RawInput { focused: true, ..Default::default() };
        ctx.run_ui(input, |ui| {
            state.manager_turn_ended(ui.ctx(), agent, TurnOutcome::Failed("timed out".into()));
        })
        .drop_without_applying_deltas();

        frame(&ctx, &mut state, vec![]);
        let seen = frame(&ctx, &mut state, vec![]);
        let title = seen.at("Office stopped with an error");
        let place = ctx.memory(|m| m.area_rect(toast_area())).unwrap();
        let close = Pos2::new(place.right() - 19.0, title.center().y);
        let click = |pressed| egui::Event::PointerButton {
            pos: close,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut state, vec![egui::Event::PointerMoved(close), click(true)]);
        frame(&ctx, &mut state, vec![click(false)]);
        assert!(state.toast.is_none());
        assert_eq!(state.active_view, ActiveView::Settings, "dismiss must not open Manager");
    }

    #[test]
    fn chord_indicator_renders_above_toast_and_announces_status() {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        state.show_toast(Toast::note("Saved"));
        state.chord_state.pending = Some(crate::keybindings::PendingChord {
            stroke: crate::keybindings::KeyStroke::new(crate::keybindings::KeyMods::default(), egui::Key::K),
            started_at: 0.0,
        });
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0)));
        let run = |state: &mut AppState| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                show_toast(ui.ctx(), state, Pos2::new(450.0, 500.0), Align2::CENTER_BOTTOM);
                show_chord_indicator(ui.ctx(), state, Pos2::new(450.0, 500.0));
            });
            let nodes = out.platform_output.accesskit_update.take().map(|u| u.nodes).unwrap_or_default();
            let spoken: Vec<_> = nodes
                .iter()
                .filter_map(|(_, n)| Some((n.role(), n.live(), n.label()?.to_owned())))
                .collect();
            out.drop_without_applying_deltas();
            spoken
        };
        run(&mut state);
        let spoken = run(&mut state);
        let toast = ctx.memory(|m| m.area_rect(toast_area())).expect("toast rect");
        let chord = ctx
            .memory(|m| m.area_rect(egui::Id::unique("paseo_chord_indicator")))
            .expect("chord indicator rect");
        assert!(chord.bottom() <= toast.top() - 7.0, "chord {chord:?} should sit above toast {toast:?}");
        assert!(
            spoken.iter().any(|(role, live, label)| {
                *role == Role::Status
                    && *live == Some(Live::Polite)
                    && label.contains("Waiting for next key")
                    && label.contains("Esc to cancel")
            }),
            "{spoken:?}"
        );
    }

    #[test]
    fn card_frame_and_radius_adapt_to_all_theme_families() {
        use crate::theme::ThemeKind;
        let (ctx, _) = test_ctx_and_state();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0)));
        ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
            let win2k = Palette::for_theme(ThemeKind::Windows2000);
            assert_eq!(toast_radius(&win2k), CornerRadius::ZERO);
            assert_eq!(card_frame(ui, &win2k, Some(Tone::Danger)).stroke.color, win2k.foreground);

            let nextstep = Palette::for_theme(ThemeKind::NextStep);
            assert_eq!(toast_radius(&nextstep), CornerRadius::ZERO);
            assert_eq!(
                card_frame(ui, &nextstep, Some(Tone::Danger)).stroke.color,
                nextstep.surface0.blend(nextstep.border_accent)
            );

            let macos9 = Palette::for_theme(ThemeKind::MacOs9);
            assert_eq!(toast_radius(&macos9), CornerRadius::same(crate::macos9::RADIUS));

            let eink = Palette::for_theme(ThemeKind::EInk);
            let eink_frame = card_frame(ui, &eink, Some(Tone::Danger));
            assert_eq!(eink_frame.shadow, egui::Shadow::NONE);
            assert_eq!(eink_frame.stroke.color, Tone::Danger.color(&eink));

            for hc_kind in [ThemeKind::HighContrastDark, ThemeKind::HighContrastLight] {
                let hc = Palette::for_theme(hc_kind);
                let hc_frame = card_frame(ui, &hc, Some(Tone::Danger));
                assert_eq!(hc_frame.stroke.color, Tone::Danger.fill(&hc));
            }
        })
        .drop_without_applying_deltas();
    }
}
