use super::relative_path;
use crate::display::{SUMMARY_LENGTH, single_line_summary};
use crate::markdown::MdStyle;
use crate::protocol::ToolCallDetail;
use crate::theme::Palette;
use crate::ui::fit;
use crate::ui::widgets::{
    cached_no_wrap_galley, diff_sign_width, label_at, muted, paint_hairline, paint_text_fades, wrapped_galley,
};
use egui::{Color32, CornerRadius, FontId, Margin, Pos2, Rangef, Rect, Sense, Stroke, Ui, Vec2};
use std::cell::Cell;

/// Maximum lines of tool output or diff before truncation.
pub(super) const MAX_DETAIL_LINES: usize = 400;

pub(super) fn has_diff(detail: &ToolCallDetail) -> bool {
    detail.unified_diff.as_deref().is_some_and(|d| !d.is_empty())
        || detail.old_string.is_some()
        || detail.new_string.is_some()
}

/// Whether the open card shows `summary` again under its header.
pub(super) fn detail_repeats(detail: &ToolCallDetail, summary: &str) -> bool {
    [
        &detail.command,
        &detail.file_path,
        &detail.path,
        &detail.pattern,
        &detail.query,
        &detail.url,
        &detail.description,
    ]
    .into_iter()
    .flatten()
    .any(|text| single_line_summary(text, SUMMARY_LENGTH) == summary)
}

/// How [`show_tool_detail`] lays out its text.
#[derive(Clone, Copy)]
pub struct DetailStyle<'a> {
    pub images: Option<crate::media::DaemonImages<'a>>,
    pub p: &'a Palette,
    /// Paths inside it are shown relative to it.
    pub cwd: Option<&'a str>,
    /// Size of the text of a plan or Markdown detail.
    pub font_size: f32,
    pub code_font_size: f32,
    /// Breaks long lines. Otherwise the caller has to scroll sideways.
    pub wrap: bool,
    /// Shows exact unformatted text/JSON instead of formatted JSON/Markdown/fields.
    pub raw: bool,
}

impl DetailStyle<'_> {
    /// Where the fill or rule of a row at `rect` goes: all across the view when lines go on
    /// sideways, since shorter rows would end in the middle of it.
    pub(in crate::ui) fn band(&self, ui: &Ui, rect: Rect) -> Rect {
        if self.wrap {
            return rect;
        }
        Rect::from_x_y_ranges(ui.clip_rect().x_range(), rect.y_range())
    }
}

pub(in crate::ui) fn show_markdown(ui: &mut Ui, p: &Palette, text: &str, style: MdStyle, cwd: Option<&str>) {
    let detail_style = DetailStyle {
        images: None,
        p,
        cwd,
        font_size: style.font_size,
        code_font_size: style.code_font_size,
        wrap: true,
        raw: false,
    };
    crate::ui::detail_render::show_markdown_block(ui, text, detail_style);
}

/// Edge-to-edge tool inputs and outputs separated by rules.
pub fn show_tool_detail(
    ui: &mut Ui,
    detail: Option<&ToolCallDetail>,
    error: Option<&str>,
    style: DetailStyle<'_>,
) {
    if !show_known_detail(ui, detail, error, None, style) {
        show_no_details(ui, style.p);
    }
}

fn show_no_details(ui: &mut Ui, p: &Palette) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| ui.label(muted(p, "No details")));
}

/// Whether [`show_known_detail`] has anything to draw for `detail` and `error`.
pub(in crate::ui) fn has_known_detail(detail: Option<&ToolCallDetail>, error: Option<&str>) -> bool {
    let error = error.filter(|s| !s.trim().is_empty());
    let non_empty = |text: Option<&str>| text.is_some_and(|s| !s.trim().is_empty());
    if let Some(d) = detail {
        if d.plan().is_some() && error.is_none() {
            return true;
        }
        if non_empty(d.command.as_deref())
            || non_empty(d.file_path.as_deref().or(d.path.as_deref()))
            || non_empty(d.pattern.as_deref().or(d.query.as_deref()))
            || non_empty(d.url.as_deref())
            || non_empty(d.description.as_deref())
            || non_empty(d.input.as_ref().map(|input| input.text.as_str()))
            || has_diff(d)
            || non_empty(detail_body(d).map(String::as_str))
            || d.exit_code.is_some_and(|code| code != 0)
        {
            return true;
        }
    }
    error.is_some()
}

/// True for tool kinds whose plain text outputs are code, terminal output, or search listings
/// rather than natural-language Markdown prose.
fn is_code_or_shell_tool(detail: &ToolCallDetail) -> bool {
    matches!(
        detail.kind.as_str(),
        "shell" | "read" | "write" | "edit" | "search" | "git" | "worktree_setup"
    )
}

/// As [`show_tool_detail`]. False when there was nothing to show.
pub(in crate::ui) fn show_known_detail(
    ui: &mut Ui,
    detail: Option<&ToolCallDetail>,
    error: Option<&str>,
    extra_description: Option<&str>,
    style: DetailStyle<'_>,
) -> bool {
    use crate::ui::detail_render::{
        BlockFormat, classify_block, looks_like_markdown, show_code_well, show_command_well,
        show_formatted_block, show_markdown_block, show_raw_block, show_section_header,
    };

    let error = error.filter(|s| !s.trim().is_empty());
    let p = style.p;
    ui.spacing_mut().item_spacing.y = 0.0;
    if let (Some(plan), None) = (detail.and_then(ToolCallDetail::plan), error) {
        if style.raw {
            show_section_header(ui, p, "Plan", None, false);
            show_raw_block(ui, plan, p.foreground, style, MAX_DETAIL_LINES);
        } else {
            let card_p = p.on_card();
            let card_style = DetailStyle { p: &card_p, ..style };
            egui::Frame::new()
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| show_markdown_block(ui, plan, card_style));
        }
        return true;
    }

    let drew = Cell::new(false);
    let start_section = |ui: &mut Ui, label: &str, format: Option<&str>, failed: bool| {
        if drew.replace(true) {
            show_rule(ui, style);
        }
        show_section_header(ui, p, label, format, failed);
    };

    let danger = p.status_text(p.status_danger, p.surface1);
    let has_failure = error.is_some()
        || detail.is_some_and(|d| d.exit_code.is_some_and(|code| code != 0));

    if let Some(d) = detail {
        if let Some(command) = d.command.as_deref().filter(|s| !s.trim().is_empty()) {
            start_section(ui, "Command", None, false);
            if style.raw {
                show_raw_block(ui, &format!("$\u{a0}{command}"), p.foreground, style, MAX_DETAIL_LINES);
            } else {
                show_command_well(ui, command, style, MAX_DETAIL_LINES);
            }
        }
        if let Some(path) = d.file_path.as_deref().or(d.path.as_deref()).filter(|s| !s.trim().is_empty()) {
            let rel = relative_path(path, style.cwd);
            start_section(ui, "Path", None, false);
            if style.raw {
                show_raw_block(ui, rel, p.foreground, style, MAX_DETAIL_LINES);
            } else {
                show_code_well(ui, rel, p.foreground, style, MAX_DETAIL_LINES);
            }
        }
        if let Some(query) = d.pattern.as_deref().or(d.query.as_deref()).filter(|s| !s.trim().is_empty()) {
            start_section(ui, "Query", None, false);
            if style.raw {
                show_raw_block(ui, query, p.foreground, style, MAX_DETAIL_LINES);
            } else {
                show_code_well(ui, query, p.foreground, style, MAX_DETAIL_LINES);
            }
        }
        if let Some(url) = d.url.as_deref().filter(|s| !s.trim().is_empty()) {
            start_section(ui, "URL", None, false);
            if style.raw {
                show_raw_block(ui, url, p.foreground, style, MAX_DETAIL_LINES);
            } else {
                show_code_well(ui, url, p.status_text(p.accent_bright, p.on_card().surface2), style, MAX_DETAIL_LINES);
            }
        }
        if let Some(description) = d.description.as_deref().filter(|s| !s.trim().is_empty()) {
            if style.raw {
                start_section(ui, "Description", None, false);
                show_raw_block(ui, description, p.foreground, style, MAX_DETAIL_LINES);
            } else if looks_like_markdown(description) {
                start_section(ui, "Description", Some("Markdown"), false);
                show_formatted_block(ui, description, BlockFormat::Markdown, false, p.foreground, style, MAX_DETAIL_LINES);
            } else {
                start_section(ui, "Description", None, false);
                show_raw_block(ui, description, p.foreground, style, MAX_DETAIL_LINES);
            }
        }
        if let Some(input) = d
            .input
            .as_ref()
            .map(|input| input.text.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            let fmt = classify_block(input, true, true, style.raw, MAX_DETAIL_LINES);
            start_section(ui, "Input", fmt.badge(), false);
            show_formatted_block(ui, input, fmt, true, p.foreground, style, MAX_DETAIL_LINES);
        }
        if has_diff(d) {
            if drew.replace(true) {
                show_rule(ui, style);
            }
            if p.win2k && style.wrap {
                // A sunken field, like the code in the other parts of the card.
                egui::Frame::new()
                    .outer_margin(Margin { left: 12, right: 12, top: 10, bottom: 10 })
                    .fill(p.on_card().surface2)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| show_diff(ui, d, style));
            } else {
                show_diff(ui, d, style);
            }
        }
        if let Some(body) = detail_body(d).filter(|s| !s.trim().is_empty()) {
            let allow_md = !is_code_or_shell_tool(d);
            let fmt = classify_block(body, allow_md, false, style.raw, MAX_DETAIL_LINES);
            start_section(ui, "Output", fmt.badge(), has_failure);
            show_formatted_block(ui, body, fmt, false, p.foreground, style, MAX_DETAIL_LINES);
        }
        if let Some(code) = d.exit_code.filter(|code| *code != 0) {
            start_section(ui, &format!("Exit code {code}"), None, true);
            ui.add_space(4.0);
        }
    }
    if detail
        .and_then(|d| d.description.as_deref())
        .is_none_or(|s| s.trim().is_empty())
        && let Some(description) = extra_description.filter(|s| !s.trim().is_empty())
    {
        if style.raw {
            start_section(ui, "Description", None, false);
            show_raw_block(ui, description, p.foreground, style, MAX_DETAIL_LINES);
        } else if looks_like_markdown(description) {
            start_section(ui, "Description", Some("Markdown"), false);
            show_formatted_block(ui, description, BlockFormat::Markdown, false, p.foreground, style, MAX_DETAIL_LINES);
        } else {
            start_section(ui, "Description", None, false);
            show_raw_block(ui, description, p.foreground, style, MAX_DETAIL_LINES);
        }
    }
    if let Some(error) = error
        .filter(|s| !s.trim().is_empty())
        .filter(|error| !detail.is_some_and(|d| error_repeats(d, error)))
    {
        start_section(ui, "Error", None, true);
        if style.raw {
            show_raw_block(ui, error, danger, style, MAX_DETAIL_LINES);
        } else {
            show_code_well(ui, error, p.status_text(p.status_danger, p.on_card().surface2), style, MAX_DETAIL_LINES);
        }
    }
    drew.get()
}

/// What a tool call returned.
fn detail_body(detail: &ToolCallDetail) -> Option<&String> {
    [&detail.output, &detail.content, &detail.result, &detail.text]
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty())
}

/// True if `error` duplicates `detail`'s output or exit code.
fn error_repeats(detail: &ToolCallDetail, error: &str) -> bool {
    let error = error.trim();
    detail_body(detail).is_some_and(|text| text.trim() == error)
        || detail.exit_code.is_some_and(|code| code != 0 && error == format!("Exit code {code}"))
}

/// The lines a tool call removed and added.
pub fn show_diff(ui: &mut Ui, detail: &ToolCallDetail, style: DetailStyle<'_>) {
    ui.add_space(4.0);
    let surface = crate::diff_highlight::active_diff_surface(ui, style.p);
    let mono = FontId::monospace(style.code_font_size);
    let column_width = ui.fonts_mut(|f| f.glyph_width(&mono, '0'));
    let ctx = ui.ctx().clone();
    let hidden = crate::diff_highlight::with_prepared_detail_diff(
        &ctx,
        detail,
        MAX_DETAIL_LINES,
        |prepared| {
            let gutter = if prepared.max_line_number > 0 {
                let digits = prepared.max_line_number.max(1).ilog10() + 1;
                (digits.max(2) as f32 * column_width + 12.0).ceil()
            } else {
                0.0
            };
            for (idx, row) in prepared.rows.iter().enumerate() {
                show_diff_line(
                    ui,
                    row,
                    prepared.spans_for(idx),
                    surface,
                    &mono,
                    gutter,
                    style,
                );
            }
            prepared.hidden
        },
    );
    if hidden > 0 {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                ui.label(muted(style.p, format!("{hidden} more lines")));
            });
    }
    ui.add_space(4.0);
}

/// A rule between two parts of a tool call.
pub fn show_rule(ui: &mut Ui, style: DetailStyle<'_>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    paint_hairline(ui, style.p, style.band(ui, rect));
}

#[inline]
fn format_line_number(mut n: u32, buf: &mut [u8; 10]) -> &str {
    let mut i = buf.len();
    if n == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while n > 0 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    // SAFETY: `buf[i..]` contains only ASCII digits.
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

fn show_diff_line(
    ui: &mut Ui,
    row: &crate::diff_highlight::DetailDiffRow,
    spans: &[crate::highlight::Span],
    surface: Color32,
    mono: &FontId,
    gutter: f32,
    style: DetailStyle<'_>,
) {
    let p = style.p;
    let sign = row.sign;
    let text = row.text.as_str();
    let (fill, sign_color) = match sign {
        '+' => (p.diff_add_bg, p.diff_add_text),
        '-' => (p.diff_del_bg, p.diff_del_text),
        _ => (Color32::TRANSPARENT, Color32::TRANSPARENT),
    };
    let sign_width = diff_sign_width(style.code_font_size);
    let indent = if sign == '@' { 0.0 } else { gutter + sign_width };
    let mut column = ui.available_width();
    let width = if style.wrap {
        (column - 24.0 - indent).floor().max(1.0)
    } else {
        f32::INFINITY
    };
    let first_line = ui.available_rect_before_wrap();
    let first_line = style.band(ui, first_line.with_max_y(first_line.top() + style.code_font_size));
    if ui.is_rect_visible(first_line) {
        fit::lacks(ui.painter(), |width| width(text, mono) + 24.0 + indent - first_line.width());
    }
    let galley = if sign == '@' {
        wrapped_galley(ui, text, mono.clone(), p.foreground_extra_muted, width)
    } else {
        let kind = match sign {
            '+' => crate::diff_cache::DiffLineKind::Add,
            '-' => crate::diff_cache::DiffLineKind::Remove,
            _ => crate::diff_cache::DiffLineKind::Context,
        };
        crate::diff_highlight::cached_diff_galley(
            ui,
            p,
            surface,
            kind,
            text,
            spans,
            row.word_highlight,
            mono,
            width,
        )
    };
    column = column.max(galley.size().x + 24.0 + indent);
    let height = galley.size().y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(column, height), Sense::hover());
    let band = style.band(ui, rect);
    if !ui.is_rect_visible(band) {
        return;
    }
    ui.painter().rect_filled(band, CornerRadius::ZERO, fill);
    if matches!(sign, '+' | '-') {
        let accent_bar = Rect::from_min_max(
            band.min,
            Pos2::new((band.left() + 2.0).min(band.right()), band.bottom()),
        );
        ui.painter().rect_filled(
            accent_bar,
            CornerRadius::ZERO,
            sign_color.gamma_multiply(0.85),
        );
    }
    if sign != '@'
        && gutter > 0.0
        && let Some(num) = row.new_line.or(row.old_line)
    {
        let mut buf = [0u8; 10];
        let num_text = format_line_number(num, &mut buf);
        let num_galley =
            cached_no_wrap_galley(ui.painter(), num_text, mono.clone(), p.foreground_extra_muted);
        let num_x = rect.left() + 12.0 + gutter - 6.0 - num_galley.size().x;
        ui.painter().galley(
            Pos2::new(num_x, rect.top()),
            num_galley,
            p.foreground_extra_muted,
        );
    }
    if matches!(sign, '+' | '-') {
        let marker = if sign == '-' { "−" } else { "+" };
        let marker = cached_no_wrap_galley(ui.painter(), marker, mono.clone(), sign_color);
        ui.painter()
            .galley(rect.min + Vec2::new(12.0 + gutter, 0.0), marker, sign_color);
    }
    let left = rect.left() + 12.0;
    let text_range = Rangef::new(left, left + indent + galley.size().x);
    label_at(ui, rect.min + Vec2::new(12.0 + indent, 0.0), galley);
    if !style.wrap {
        paint_text_fades(ui, band, text_range, fill);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::show_with_end_fades;
    use egui::Shape;

    #[test]
    fn a_changed_line_keeps_its_fill_across_the_view_when_lines_do_not_wrap() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let detail = ToolCallDetail {
            new_string: Some(format!("short\n{}", "x".repeat(200))),
            ..Default::default()
        };
        let style = DetailStyle { images: None, p: &p, cwd: None, font_size: 15.0, code_font_size: 12.0, wrap: false, raw: false };
        for scroll in [0.0, 150.0, 1000.0] {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let area = egui::ScrollArea::both().horizontal_scroll_offset(scroll);
                show_with_end_fades(ui, area.auto_shrink([false, false]), |ui, _| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    show_diff(ui, &detail, style);
                });
            });
            output.textures_delta.clear();
            let fills = output.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == p.diff_add_bg => Some(rect.rect.x_range()),
                _ => None,
            });
            assert_eq!(fills.collect::<Vec<_>>(), [screen.x_range(); 2], "{scroll}");
        }
    }

    #[test]
    fn show_diff_renders_unified_hunks_for_old_and_new_file_snapshots() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 10\n", "line 10 updated\n");
        let detail = ToolCallDetail {
            old_string: Some(old),
            new_string: Some(new),
            ..Default::default()
        };
        assert_eq!(detail.diff_stats(), (1, 1));

        let style = DetailStyle { images: None, p: &p, cwd: None, font_size: 15.0, code_font_size: 12.0, wrap: false, raw: false };
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            show_diff(ui, &detail, style);
        });
        output.textures_delta.clear();
        let added = output
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, Shape::Rect(rect) if rect.fill == p.diff_add_bg))
            .count();
        let removed = output
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, Shape::Rect(rect) if rect.fill == p.diff_del_bg))
            .count();
        let texts: Vec<&str> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!((added, removed), (1, 1));
        assert!(texts.contains(&"@@ -7,7 +7,7 @@"), "texts={texts:?}");
        assert!(texts.contains(&"line 7") && texts.contains(&"line 13"));
        assert!(!texts.contains(&"line 1") && !texts.contains(&"line 20"));
    }

    #[test]
    fn show_diff_renders_syntax_colors_and_word_diff_on_html_style_diff() {
        let ctx = egui::Context::default();
        while !crate::highlight::is_ready("html", "<html><style>:root{}</style></html>", &ctx) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let diff = [
            "diff --git a/docs/index.html b/docs/index.html",
            "--- a/docs/index.html",
            "+++ b/docs/index.html",
            "@@ -1,6 +1,6 @@",
            " <html lang=\"en\">",
            " <style>",
            " :root {",
            "-  --bg: #0d1117;",
            "+  --bg: #0a0d12;",
            " }",
        ]
        .join("\n");
        let detail = ToolCallDetail {
            file_path: Some("docs/index.html".into()),
            unified_diff: Some(diff),
            ..Default::default()
        };
        let style = DetailStyle {
            images: None,
            p: &p,
            cwd: None,
            font_size: 15.0,
            code_font_size: 12.0,
            wrap: false,
            raw: false,
        };
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            show_diff(ui, &detail, style);
        });
        output.textures_delta.clear();

        let find_galley = |needle: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().contains(needle) => Some(&t.galley),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing text shape for {needle:?}"))
        };

        let ctx_galley = find_galley("<html lang=\"en\">");
        let ctx_colors: std::collections::HashSet<_> =
            ctx_galley.job.sections.iter().map(|s| s.format.color).collect();
        assert!(ctx_colors.len() >= 3, "expected syntax-highlighted HTML context line");

        let rem_galley = find_galley("--bg: #0d1117;");
        let rem_colors: std::collections::HashSet<_> =
            rem_galley.job.sections.iter().map(|s| s.format.color).collect();
        assert!(rem_colors.len() >= 2, "expected syntax-highlighted CSS removed line");
        assert!(
            rem_galley.job.sections.iter().any(|s| s.format.background != Color32::TRANSPARENT),
            "expected inline word-diff background on removed line"
        );

        let add_galley = find_galley("--bg: #0a0d12;");
        let add_colors: std::collections::HashSet<_> =
            add_galley.job.sections.iter().map(|s| s.format.color).collect();
        assert!(add_colors.len() >= 2, "expected syntax-highlighted CSS added line");
        assert!(
            add_galley.job.sections.iter().any(|s| s.format.background != Color32::TRANSPARENT),
            "expected inline word-diff background on added line"
        );
    }

    #[test]
    fn an_error_that_repeats_the_output_or_exit_code_is_left_out() {
        let detail = ToolCallDetail {
            output: Some("2 failed\n".into()),
            exit_code: Some(1),
            ..Default::default()
        };
        assert!(error_repeats(&detail, "2 failed"));
        assert!(error_repeats(&detail, "Exit code 1"));
        assert!(!error_repeats(&detail, "Exit code 2"));
        assert!(!error_repeats(&ToolCallDetail::default(), "Denied"));
    }

    #[test]
    fn first_lines_reports_a_cut() {
        use crate::ui::detail_render::first_lines;
        assert_eq!(first_lines("a\nb\nc", 2), ("a\nb", true));
        assert_eq!(first_lines("a\nb\n", 2), ("a\nb", false));
        assert_eq!(first_lines("a", 2), ("a", false));
    }

    #[test]
    fn sub_agent_detail_renders_description_and_skips_empty_details() {
        let empty = ToolCallDetail {
            kind: "sub_agent".into(),
            sub_agent_type: Some("Sub-agent".into()),
            ..Default::default()
        };
        assert!(!has_known_detail(Some(&empty), None));
        assert!(has_known_detail(Some(&empty), Some("Sub-agent failed")));

        let empty_diff = ToolCallDetail {
            kind: "edit".into(),
            unified_diff: Some(String::new()),
            ..Default::default()
        };
        assert!(!has_known_detail(Some(&empty_diff), None));

        let with_desc = ToolCallDetail {
            kind: "sub_agent".into(),
            sub_agent_type: Some("Sub-agent".into()),
            description: Some("Inspect the tax binaries.".into()),
            ..Default::default()
        };
        assert!(has_known_detail(Some(&with_desc), None));
        assert!(detail_repeats(&with_desc, "Inspect the tax binaries."));

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = DetailStyle { images: None, p: &p, cwd: None, font_size: 14.0, code_font_size: 12.0, wrap: true, raw: false };
        let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        let mut drew = false;
        let mut output = ctx.run_ui(input, |ui| {
            drew = show_known_detail(ui, Some(&with_desc), None, None, style);
        });
        output.textures_delta.clear();
        assert!(drew);
        let texts: Vec<&str> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Inspect the tax binaries."), "texts={texts:?}");
    }

    #[test]
    fn whitespace_only_error_does_not_suppress_plan_detail() {
        let plan_detail = ToolCallDetail {
            kind: "plan".into(),
            plan: Some("Ship the release checklist".into()),
            ..Default::default()
        };
        assert!(has_known_detail(Some(&plan_detail), Some("   ")));

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0));
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let style = DetailStyle {
            images: None,
            p: &p,
            cwd: None,
            font_size: 14.0,
            code_font_size: 12.0,
            wrap: true,
            raw: false,
        };
        let mut drew = false;
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                drew = show_known_detail(ui, Some(&plan_detail), Some("  \n "), None, style);
            },
        );
        out.textures_delta.clear();
        assert!(drew);
        let texts: Vec<&str> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Ship the release checklist")),
            "expected plan text to render, got {texts:?}"
        );
    }
}
