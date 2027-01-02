use std::ops::Range;

use crate::highlight::{self, Token};
use crate::markdown::inline_code_font;
use crate::theme::Palette;
use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Color32, CornerRadius, Stroke, TextFormat};
use fastframe_fonts::Weight;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct MarkdownColors {
    muted: Color32,
    code_mark: Color32,
    code_fill: Color32,
    code_radius: u8,
    tokens: [Color32; Token::ALL.len()],
    weighted: bool,
}

impl MarkdownColors {
    pub(in crate::ui) fn for_palette(p: &Palette) -> Self {
        let code_fill = if p.surface2 == p.block_fill() {
            p.surface3
        } else {
            p.surface2
        };
        Self {
            muted: p.foreground_muted,
            code_mark: p.status_text(p.foreground_muted, code_fill),
            code_fill,
            code_radius: if p.win2k || p.macos9 || p.nextstep { 0 } else { 4 },
            tokens: Token::ALL.map(|token| p.status_text(token.color(p), code_fill)),
            weighted: p.eink,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Italic,
    Bold,
    BoldItalic,
    Strike,
    Code,
}

impl Style {
    fn apply(self, format: &mut TextFormat, colors: MarkdownColors) {
        match self {
            Self::Italic => format.italics = true,
            Self::Bold => format.font_id = Weight::SemiBold.font_id(format.font_id.size),
            Self::BoldItalic => {
                format.font_id = Weight::SemiBold.font_id(format.font_id.size);
                format.italics = true;
            }
            Self::Strike => format.strikethrough = Stroke::new(1.0, format.color),
            Self::Code => {
                format.font_id = inline_code_font(format.font_id.size);
                format.background = colors.code_fill;
                format.background_corner_radius = CornerRadius::same(colors.code_radius);
                format.expand_bg = 0.0;
            }
        }
    }
}

enum MarkKind {
    Pending,
    Open(Style),
    Close(Style),
    Token(Token),
}

struct Mark {
    range: Range<usize>,
    kind: MarkKind,
}

fn open(marks: &mut Vec<Mark>, range: Range<usize>) -> usize {
    let index = marks.len();
    marks.push(Mark {
        range,
        kind: MarkKind::Pending,
    });
    index
}

fn close(marks: &mut Vec<Mark>, index: usize, range: Range<usize>, style: Style) {
    marks[index].kind = MarkKind::Open(style);
    marks.push(Mark {
        range,
        kind: MarkKind::Close(style),
    });
}

fn fence(line: &str) -> Option<Range<usize>> {
    let rest = line.trim_start_matches(' ');
    let start = line.len() - rest.len();
    let marker = *rest.as_bytes().first()?;
    if start > 3 || !matches!(marker, b'`' | b'~') {
        return None;
    }
    let count = rest.bytes().take_while(|&byte| byte == marker).count();
    (count >= 3).then_some(start..start + count)
}

// Scan delimiters in source order. Pending marks are promoted only when their closing
// delimiter arrives. Code takes precedence over emphasis inside its delimiters.
fn marks(text: &str, ctx: &egui::Context) -> (Vec<Mark>, bool) {
    let mut marks = Vec::<Mark>::new();
    let mut ready = true;
    let mut emphasis = Vec::new();
    let mut block = None::<(u8, usize, usize)>;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let bytes = line.as_bytes();
        let at_fence = fence(line);
        if let Some((marker, count, index)) = block {
            if let Some(range) = at_fence
                && bytes[range.start] == marker
                && range.len() >= count
                && line[range.end..].trim_ascii().is_empty()
            {
                let start = marks[index].range.end;
                ready &= mark_tokens(&mut marks, &text[start..offset], start, ctx);
                close(
                    &mut marks,
                    index,
                    offset + range.start..offset + range.end,
                    Style::Code,
                );
                block = None;
            }
        } else if let Some(range) = at_fence
            && (bytes[range.start] == b'~' || !line[range.end..].contains('`'))
        {
            let index = open(&mut marks, offset + range.start..offset + range.end);
            block = Some((bytes[range.start], range.len(), index));
        } else {
            emphasis.clear();
            inline_marks(line, offset, &mut emphasis, &mut marks);
        }
        offset += line.len();
    }
    (marks, ready)
}

// Keep the info string and the line breaks in the draft, outside the syntax spans.
fn mark_tokens(marks: &mut Vec<Mark>, body: &str, start: usize, ctx: &egui::Context) -> bool {
    let Some((info, code)) = body.split_once('\n') else { return true };
    let Some(lang) = info.split_whitespace().next() else { return true };
    let mut offset = start + info.len() + 1;
    let code = code.trim_end_matches('\n');
    if code.is_empty() {
        return true;
    }
    if !highlight::is_ready(lang, code, ctx) {
        return false;
    }
    if let Some(tokens) = highlight::tokens(lang, code) {
        for (i, line) in code.split('\n').enumerate() {
            for span in tokens.line(i) {
                marks.push(Mark {
                    range: offset + span.range.start..offset + span.range.end,
                    kind: MarkKind::Token(span.token),
                });
            }
            offset += line.len() + 1;
        }
    }
    true
}

fn inline_marks(
    line: &str,
    offset: usize,
    emphasis: &mut Vec<((u8, usize), usize)>,
    marks: &mut Vec<Mark>,
) {
    let bytes = line.as_bytes();
    let mut at = 0;
    let mut code = None::<(usize, usize)>;
    // Only one opener per delimiter, so searching this stack takes at most seven steps.
    while at < bytes.len() {
        let marker = bytes[at];
        if code.is_none()
            && marker == b'\\'
            && bytes.get(at + 1).is_some_and(u8::is_ascii_punctuation)
        {
            at += 2;
            continue;
        }
        if !matches!(marker, b'`' | b'*' | b'_' | b'~') || (code.is_some() && marker != b'`') {
            at += 1;
            continue;
        }

        let start = at;
        while bytes.get(at) == Some(&marker) {
            at += 1;
        }
        let count = at - start;
        let range = offset + start..offset + at;
        let style = match (marker, count) {
            (b'`', _) => {
                match code {
                    Some((len, index)) if len == count => {
                        close(marks, index, range, Style::Code);
                        code = None;
                    }
                    Some(_) => {}
                    None => code = Some((count, open(marks, range))),
                }
                continue;
            }
            (b'*' | b'_', 1) => Style::Italic,
            (b'*' | b'_', 2) => Style::Bold,
            (b'*' | b'_', 3) => Style::BoldItalic,
            (b'~', 2) => Style::Strike,
            _ => continue,
        };

        let before = line[..start].chars().next_back();
        let after = line[at..].chars().next();
        let can_open = after.is_some_and(|c| !c.is_whitespace())
            && (marker != b'_' || !before.is_some_and(char::is_alphanumeric));
        let can_close = before.is_some_and(|c| !c.is_whitespace())
            && (marker != b'_' || !after.is_some_and(char::is_alphanumeric));
        let existing = emphasis
            .iter()
            .rposition(|&(key, _)| key == (marker, count));
        if let Some(pos) = existing {
            if can_close {
                close(marks, emphasis[pos].1, range, style);
                emphasis.truncate(pos);
            }
        } else if can_open {
            emphasis.push(((marker, count), open(marks, range)));
        }
    }
}

/// Returns false while a grammar is loading so the next repaint can apply its colors.
pub(in crate::ui) fn style_editor_markdown(
    job: &mut LayoutJob,
    colors: MarkdownColors,
    ctx: &egui::Context,
) -> bool {
    let (marks, ready) = marks(&job.text, ctx);
    let mut marks = marks
        .into_iter()
        .filter(|mark| !matches!(mark.kind, MarkKind::Pending))
        .peekable();
    if marks.peek().is_none() {
        return ready;
    }

    let base = job.sections[0].format.clone();
    let mut format = base.clone();
    let mut delimiters = base.clone();
    delimiters.color = colors.muted;
    let mut parents = Vec::new();
    let mut at = 0;
    job.sections.clear();
    let mut section = |byte_range: Range<usize>, format: &TextFormat| {
        if !byte_range.is_empty() {
            job.sections.push(LayoutSection::new(
                ByteIndex(byte_range.start)..ByteIndex(byte_range.end),
                format.clone(),
            ));
        }
    };
    for mark in marks {
        section(at..mark.range.start, &format);
        at = mark.range.end;
        if let MarkKind::Token(token) = mark.kind {
            let mut syntax = format.clone();
            syntax.color = colors.tokens[token as usize];
            syntax.font_id = highlight::token_font(&format.font_id, token, colors.weighted);
            section(mark.range, &syntax);
            continue;
        }
        if matches!(
            mark.kind,
            MarkKind::Open(Style::Code) | MarkKind::Close(Style::Code)
        ) {
            // On the fill of the code, which they pad.
            let mut code_marks = delimiters.clone();
            Style::Code.apply(&mut code_marks, colors);
            code_marks.color = colors.code_mark;
            section(mark.range, &code_marks);
        } else {
            section(mark.range, &delimiters);
        }
        match mark.kind {
            MarkKind::Open(style) => {
                parents.push(format.clone());
                style.apply(&mut format, colors);
            }
            MarkKind::Close(_) => format = parents.pop().expect("matched opener"),
            MarkKind::Pending | MarkKind::Token(_) => unreachable!(),
        }
    }
    section(at..job.text.len(), &format);
    ready
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ThemeKind, contrast};
    use egui::FontId;

    fn job(text: &str, p: Palette) -> LayoutJob {
        let mut job = LayoutJob::single_section(
            text.to_owned(),
            TextFormat {
                font_id: FontId::proportional(14.0),
                line_height: Some(19.6),
                color: p.foreground,
                ..Default::default()
            },
        );
        job.wrap.max_width = 80.0;
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        let plain = job.clone();
        while !style_editor_markdown(&mut job, MarkdownColors::for_palette(&p), &ctx) {
            assert!(start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(5));
            job = plain.clone();
        }
        assert_eq!(job.text, text);
        assert_eq!(job.wrap.max_width, 80.0);
        let mut end = 0;
        for section in &job.sections {
            assert_eq!(section.byte_range.start.0, end);
            assert!(text.is_char_boundary(section.byte_range.start.0));
            assert!(text.is_char_boundary(section.byte_range.end.0));
            assert_eq!(section.format.line_height, Some(19.6));
            end = section.byte_range.end.0;
        }
        assert_eq!(end, text.len());
        job
    }

    fn at<'a>(job: &'a LayoutJob, text: &str) -> &'a TextFormat {
        let index = ByteIndex(job.text.find(text).unwrap());
        &job.sections
            .iter()
            .find(|s| s.byte_range.contains(&index))
            .unwrap()
            .format
    }

    #[test]
    fn inline_styles_and_delimiters() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let job = job("`foo` **bar** __bold__ *baz* _italic_ ~~strike~~", p);
        assert_eq!(at(&job, "foo").font_id, inline_code_font(14.0));
        assert_eq!(at(&job, "foo").background, p.surface2);
        assert_eq!(at(&job, "`"), &TextFormat { color: at(&job, "`").color, ..at(&job, "foo").clone() });
        assert_eq!(at(&job, "foo").color, p.foreground);
        for bold in ["bar", "bold"] {
            assert_eq!(at(&job, bold).font_id, Weight::SemiBold.font_id(14.0));
        }
        for italic in ["baz", "italic"] {
            assert!(at(&job, italic).italics);
        }
        assert_eq!(
            at(&job, "strike").strikethrough,
            Stroke::new(1.0, p.foreground)
        );
        for delimiter in ["`", "**", "__", "*baz", "_italic", "~~"] {
            let format = at(&job, delimiter);
            assert_eq!(format.color, p.foreground_muted, "{delimiter}");
            assert_eq!(format.strikethrough, Stroke::NONE);
            assert!(!format.italics);
        }
        assert_eq!(
            job.sections
                .iter()
                .filter(|s| s.format.color == p.foreground_muted)
                .count(),
            12
        );
    }

    #[test]
    fn incomplete_delimiters_and_identifiers_stay_plain() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        for text in [
            "`foo",
            "**bar",
            "*baz",
            "__bold",
            "_italic",
            "~~strike~",
            "***both**",
            "snake_case_ident",
            "left__middle__right",
            "日本_語_名",
            "\\*escaped*",
            "```rust\n**still plain**\n``",
            "  ",
        ] {
            let job = job(text, p);
            assert_eq!(job.sections.len(), 1, "{text}");
            let format = &job.sections[0].format;
            assert_eq!(format.font_id, FontId::proportional(14.0), "{text}");
            assert_eq!(format.color, p.foreground, "{text}");
            assert!(!format.italics, "{text}");
            assert_eq!(format.strikethrough, Stroke::NONE, "{text}");
        }
    }

    #[test]
    fn nesting_restores_outer_styles_and_leaves_code_literal() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let job = job(
            "***both*** **bold `*literal*` still bold** ~~gone _gone italic_~~ plain",
            p,
        );
        assert!(at(&job, "both").italics);
        assert_eq!(at(&job, "both").font_id, Weight::SemiBold.font_id(14.0));
        assert_eq!(
            at(&job, "still bold").font_id,
            Weight::SemiBold.font_id(14.0)
        );
        assert_eq!(at(&job, "*literal*").font_id, inline_code_font(14.0));
        assert_eq!(at(&job, "*literal*").background, p.surface2);
        assert!(at(&job, "gone italic").italics);
        assert_ne!(at(&job, "gone italic").strikethrough, Stroke::NONE);
        assert_eq!(at(&job, "plain").strikethrough, Stroke::NONE);
        assert_eq!(at(&job, "plain").font_id, FontId::proportional(14.0));
    }

    #[test]
    fn fences_and_unicode_preserve_exact_byte_ranges() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let job = job(
            "🌱 **café**\r\n  ````rs\r\n```\n_猫_ 👩‍🔬\n  ```` \r\n_再見_\n~~~\n*raw*\n~~~",
            p,
        );
        for mono in ["````rs", "rs\r\n", "_猫_ 👩‍🔬", "*raw*"] {
            assert_eq!(at(&job, mono).font_id, inline_code_font(14.0));
        }
        assert!(!at(&job, "_猫_").italics);
        assert!(at(&job, "再見").italics);
        assert_eq!(at(&job, "café").font_id, Weight::SemiBold.font_id(14.0));
        assert_eq!(at(&job, "🌱").font_id, FontId::proportional(14.0));
    }

    #[test]
    fn syntax_spans_respect_fence_boundaries_and_language_tags() {
        let p = Palette::for_theme(ThemeKind::Light);
        let job = job(
            "🍃\n  ~~~SQL title\r\nSELECT '猫'\r\nFROM t\r\n  ~~~\n\
             ```unknown-lang\nWHERE x\n```\n`LIMIT` **after**",
            p,
        );
        let colors = MarkdownColors::for_palette(&p);
        for word in ["SELECT", "FROM"] {
            assert_eq!(at(&job, word).color, colors.tokens[Token::Keyword as usize]);
        }
        assert_eq!(at(&job, "猫").color, colors.tokens[Token::Text as usize]);
        for word in ["SQL", "title", "WHERE", "LIMIT"] {
            assert_eq!(at(&job, word).color, p.foreground);
        }
        assert_eq!(at(&job, "after").font_id, Weight::SemiBold.font_id(14.0));
    }

    #[test]
    fn markdown_stays_readable_in_every_composer_theme() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            let job = job("`code` ~~strike~~", p);
            let layout_background = p.block_fill();
            let code = at(&job, "code");
            assert_ne!(code.background, layout_background, "{theme:?}");
            assert!(contrast(code.color, code.background) >= 4.5, "{theme:?}");
            assert!(
                contrast(at(&job, "`").color, code.background) >= 4.5,
                "{theme:?}"
            );
            assert!(
                contrast(at(&job, "strike").strikethrough.color, layout_background) >= 4.5,
                "{theme:?}"
            );
        }
    }

    #[test]
    fn long_unmatched_runs_and_sparse_spans_keep_section_count_small() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let text = format!("{}\n{}\n**end**", "x_".repeat(32_768), "`".repeat(32_768));
        // The long bare backtick run opens a fence.
        assert_eq!(job(&text, p).sections.len(), 1);
        let text = format!("{}\n**end**", "x_".repeat(32_768));
        assert_eq!(job(&text, p).sections.len(), 4);
    }
}
