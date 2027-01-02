//! File changes recorded in tool results, scoped to a single conversation turn.
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{Context, Direction, Id, Ui, Vec2};

use crate::diff_cache::unified_diff_lines;
use crate::display::plural;
use crate::icons::Icon;
use crate::local_diff::parse_unified_patch;
use crate::protocol::{ParsedDiffFile, ToolCallDetail};
use crate::state::{TimelineRow, TimelineRowKind};
use crate::theme::Palette;

use super::widgets::{ButtonKind, TextButton, paint_edge_fade, tooltip};

const PREVIEW: &str = "turn_change_preview";
const MAX_CHIP_CHARS: usize = 36;
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) file: Arc<ParsedDiffFile>,
    pub(super) revision: u64,
}

pub(super) fn preview(ctx: &Context) -> Option<Preview> {
    ctx.data(|data| data.get_temp(Id::unique(PREVIEW)))
}

pub(super) fn close(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Preview>(Id::unique(PREVIEW)));
}

fn open(ctx: &Context, file: ParsedDiffFile) {
    let revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::unique(PREVIEW),
            Preview {
                file: Arc::new(file),
                revision,
            },
        );
    });
    ctx.request_repaint();
}

fn recorded_edit(row: &TimelineRow) -> Option<(&str, &ToolCallDetail)> {
    let TimelineRowKind::ToolCall {
        status,
        error: None,
        detail: Some(detail),
        ..
    } = &row.kind
    else {
        return None;
    };
    if status != "completed"
        || detail.exit_code.is_some_and(|code| code != 0)
        || !matches!(detail.kind.as_str(), "edit" | "write")
    {
        return None;
    }
    let path = detail
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| detail.path.as_deref().map(str::trim).filter(|s| !s.is_empty()))?;
    Some((path, detail))
}

fn file_diff(path: &str, edits: &[&ToolCallDetail]) -> ParsedDiffFile {
    let mut file = ParsedDiffFile {
        path: path.into(),
        ..Default::default()
    };
    for edit in edits {
        let (hunks, binary) =
            if let Some(patch) = edit.unified_diff.as_deref().filter(|s| !s.is_empty()) {
                parse_unified_patch(patch)
            } else if let (Some(old), Some(new)) = (&edit.old_string, &edit.new_string) {
                // Old/new strings can be excerpts. Show their changes without claiming to know
                // where those excerpts started in the file.
                let mut patch = String::new();
                for line in unified_diff_lines(old, new) {
                    if line.sign != '@' {
                        patch.push(line.sign);
                    }
                    patch.push_str(&line.text);
                    patch.push('\n');
                }
                let (mut hunks, binary) = parse_unified_patch(&patch);
                for hunk in &mut hunks {
                    hunk.header = None;
                    hunk.old_start = None;
                    hunk.new_start = None;
                }
                (hunks, binary)
            } else {
                // A write can replace an existing file. Its new contents alone are insufficient
                // to reconstruct the edit.
                continue;
            };
        file.is_binary |= binary;
        for line in hunks.iter().flat_map(|hunk| &hunk.lines) {
            file.additions += u32::from(line.kind == "add");
            file.deletions += u32::from(line.kind == "remove");
        }
        file.hunks.extend(hunks);
    }
    file
}

fn relative_path<'a>(path: &'a str, cwd: &str) -> Cow<'a, str> {
    let cwd = cwd.trim_end_matches(['/', '\\']);
    let rel = if cwd.is_empty() {
        path
    } else {
        path.strip_prefix(cwd)
            .and_then(|path| path.strip_prefix(['/', '\\']))
            .unwrap_or(path)
    };
    let mut trimmed = rel;
    while let Some(rest) = trimmed
        .strip_prefix("./")
        .or_else(|| trimmed.strip_prefix(".\\"))
    {
        if rest.is_empty() {
            break;
        }
        trimmed = rest;
    }
    if trimmed.contains('\\') {
        Cow::Owned(trimmed.replace('\\', "/"))
    } else {
        Cow::Borrowed(trimmed)
    }
}

fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path)
}

fn trailing_segments(path: &str, count: usize) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let mut seen = 0;
    for (idx, ch) in trimmed.char_indices().rev() {
        if matches!(ch, '/' | '\\') {
            seen += 1;
            if seen == count {
                return &trimmed[idx + 1..];
            }
        }
    }
    trimmed
}

fn elide_chip_label(text: &str) -> Cow<'_, str> {
    let total = text.chars().count();
    if total <= MAX_CHIP_CHARS {
        return Cow::Borrowed(text);
    }
    let head = 16;
    let tail = MAX_CHIP_CHARS - head - 1;
    let head_end = text
        .char_indices()
        .nth(head)
        .map_or(text.len(), |(idx, _)| idx);
    let tail_start = text
        .char_indices()
        .nth(total - tail)
        .map_or(0, |(idx, _)| idx);
    Cow::Owned(format!("{}…{}", &text[..head_end], &text[tail_start..]))
}

/// Minimal label for `path` that stays distinct from sibling paths in the same turn.
fn chip_label<'a>(path: &'a str, all_paths: &[&str]) -> Cow<'a, str> {
    let base = basename(path);
    let duplicates = all_paths
        .iter()
        .filter(|&&other| basename(other) == base)
        .count();
    let candidate = if duplicates <= 1 {
        base
    } else {
        let mut chosen = path.trim_end_matches(['/', '\\']);
        for segments in 2..=6 {
            let suffix = trailing_segments(path, segments);
            let collisions = all_paths
                .iter()
                .filter(|&&other| trailing_segments(other, segments) == suffix)
                .count();
            if collisions <= 1 || suffix == chosen {
                chosen = suffix;
                break;
            }
        }
        chosen
    };
    elide_chip_label(candidate)
}

pub(super) fn show(ui: &mut Ui, p: &Palette, turn_id: u64, cwd: &str, rows: &[TimelineRow]) {
    let mut files = BTreeMap::<Cow<'_, str>, usize>::new();
    for (path, _) in rows.iter().filter_map(recorded_edit) {
        *files.entry(relative_path(path, cwd)).or_default() += 1;
    }
    if files.is_empty() {
        return;
    }

    let paths: Vec<&str> = if files.len() > 1 {
        files.keys().map(Cow::as_ref).collect()
    } else {
        Vec::new()
    };
    let mut clicked_path: Option<Cow<'_, str>> = None;

    ui.add_space(4.0);
    ui.push_id(("turn_files", turn_id), |ui| {
        // The chip strip paints its own fades on non-glass surfaces; disable ScrollArea's built-in
        // fade so fades do not double-paint or bleed over glass backdrops.
        let fade_size = ui.spacing().scroll.fade.size;
        let fade = std::mem::take(&mut ui.spacing_mut().scroll.fade.strength);
        let focus_pad = if fade > 0.0 && p.glass.is_none() {
            fade_size
        } else {
            0.0
        };
        let shown = egui::ScrollArea::horizontal()
            .id_salt(("turn_files_scroll", turn_id))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (path, &count) in &files {
                        let path_str = path.as_ref();
                        let label = if paths.is_empty() {
                            elide_chip_label(basename(path_str))
                        } else {
                            chip_label(path_str, &paths)
                        };
                        let resp = TextButton::new(ButtonKind::Secondary, label.as_ref())
                            .icon(Icon::FileDiff)
                            .show(ui, p);
                        if resp.gained_focus() {
                            let target = if focus_pad > 0.0 {
                                resp.rect.expand2(Vec2::new(focus_pad, 0.0))
                            } else {
                                resp.rect
                            };
                            ui.scroll_to_rect(target, None);
                        }
                        let tip = if resp.contains_pointer() {
                            if count > 1 {
                                Cow::Owned(format!(
                                    "{path_str} · {} · View diff",
                                    plural(count, "edit")
                                ))
                            } else {
                                Cow::Owned(format!("{path_str} · View diff"))
                            }
                        } else {
                            Cow::Borrowed(path_str)
                        };
                        if tooltip(resp, p, tip.as_ref(), None).clicked() {
                            clicked_path = Some(path.clone());
                        }
                    }
                });
            });
        ui.spacing_mut().scroll.fade.strength = fade;
        if p.glass.is_none() {
            let stack_bg = ui.stack().bg_color();
            let fade_fill = if stack_bg.a() > 0 { stack_bg } else { p.surface0 };
            let hidden_left = shown.state.clamped_offset().x;
            let hidden_right =
                (shown.content_size.x - shown.inner_rect.width() - hidden_left).max(0.0);
            paint_edge_fade(
                ui,
                shown.inner_rect,
                Direction::LeftToRight,
                hidden_left,
                fade_fill,
            );
            paint_edge_fade(
                ui,
                shown.inner_rect,
                Direction::RightToLeft,
                hidden_right,
                fade_fill,
            );
        }
    });

    if let Some(target) = clicked_path {
        let target_str = target.as_ref();
        let edits: Vec<&ToolCallDetail> = rows
            .iter()
            .filter_map(recorded_edit)
            .filter_map(|(path, detail)| {
                (relative_path(path, cwd).as_ref() == target_str).then_some(detail)
            })
            .collect();
        open(ui.ctx(), file_diff(target_str, &edits));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AgentTimeline, AppState};
    use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
    use serde_json::json;

    fn edit(timeline: &mut AgentTimeline, id: &str, status: &str, old: &str, new: &str) {
        let item = json!({
            "type": "tool_call",
            "callId": id,
            "name": "Edit",
            "status": status,
            "detail": {
                "type": "edit",
                "filePath": "/repo/source.txt",
                "oldString": old,
                "newString": new
            }
        });
        timeline.push_item(serde_json::from_value(item).unwrap(), "", None);
    }

    #[test]
    fn chip_opens_only_its_turn_in_both_diff_modes() {
        let ctx = Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:0/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let palette = state.palette;
        let mut timeline = AgentTimeline::new("agent");
        edit(
            &mut timeline,
            "first",
            "completed",
            "first before",
            "first after",
        );
        let second = timeline.rows.len();
        edit(
            &mut timeline,
            "second",
            "completed",
            "second before",
            "second after",
        );
        edit(
            &mut timeline,
            "failed",
            "failed",
            "second after",
            "never written",
        );

        let mut frame = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show(ui, &palette, 1, "/repo", &timeline.rows[..second]);
                show(ui, &palette, 2, "/repo", &timeline.rows[second..]);
                crate::ui::explorer::show_diff_popup(ui.ctx(), &mut state);
            });
            output.textures_delta.clear();
            output.shapes
        };
        let _ = frame(vec![]);
        let chips = frame(vec![]);
        let positions: Vec<_> = chips
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "source.txt" => {
                    Some(text.pos + Vec2::new(8.0, 6.0))
                }
                _ => None,
            })
            .collect();
        assert_eq!(positions.len(), 2);
        let point = positions[1];
        frame(vec![Event::PointerMoved(point)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        let active = preview(&ctx).expect("second turn diff");
        assert_eq!((active.file.additions, active.file.deletions), (1, 1));
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        use crate::diff_cache::{DiffViewMode, with_explorer_state};
        for (shortcut, mode) in [
            (Key::U, DiffViewMode::Unified),
            (Key::S, DiffViewMode::Split),
        ] {
            frame(vec![key(shortcut)]);
            with_explorer_state(Id::unique("turn_diff_popup"), |view| {
                assert_eq!(view.diff_mode, mode)
            });
            let shapes = frame(vec![]);
            let texts: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|text| text.contains("second before")),
                "{texts:?}"
            );
            assert!(
                texts.iter().any(|text| text.contains("second after")),
                "{texts:?}"
            );
            assert!(
                !texts
                    .iter()
                    .any(|text| text.contains("first after") || text.contains("never written"))
            );
        }
        frame(vec![key(Key::Escape)]);
        assert!(preview(&ctx).is_none());
    }

    #[test]
    fn duplicate_basenames_disambiguate_and_long_names_elide() {
        let single = ["src/ui/turn_changes.rs"];
        assert_eq!(chip_label(single[0], &single), "turn_changes.rs");

        let dupes = ["src/a/mod.rs", "src/b/mod.rs"];
        assert_eq!(chip_label(dupes[0], &dupes), "a/mod.rs");
        assert_eq!(chip_label(dupes[1], &dupes), "b/mod.rs");

        let nested = ["pkg1/src/ui/mod.rs", "pkg2/src/ui/mod.rs"];
        assert_eq!(chip_label(nested[0], &nested), "pkg1/src/ui/mod.rs");
        assert_eq!(chip_label(nested[1], &nested), "pkg2/src/ui/mod.rs");

        let long = ["very_long_generated_artifact_report_2027_01_02_final.rs"];
        let elided = chip_label(long[0], &long);
        assert_eq!(elided.chars().count(), MAX_CHIP_CHARS);
        assert!(elided.contains('…'));
        assert!(elided.ends_with("_final.rs"));
    }

    #[test]
    fn relative_path_coalesces_dot_slash_and_cwd_variants() {
        assert_eq!(relative_path("/repo/src/lib.rs", "/repo"), "src/lib.rs");
        assert_eq!(relative_path("./src/lib.rs", "/repo"), "src/lib.rs");
        assert_eq!(relative_path("././src/lib.rs", "/repo"), "src/lib.rs");
        assert_eq!(relative_path("../other/lib.rs", "/repo"), "../other/lib.rs");
        assert_eq!(relative_path(r"C:\repo\src\lib.rs", r"C:\repo"), "src/lib.rs");
        assert_eq!(relative_path(r".\src\lib.rs", "/repo"), "src/lib.rs");
    }

    #[test]
    fn recorded_edit_falls_back_when_file_path_is_blank() {
        let mut timeline = AgentTimeline::new("agent");
        let item = json!({
            "type": "tool_call",
            "callId": "blank-fp",
            "name": "Edit",
            "status": "completed",
            "detail": {
                "type": "edit",
                "filePath": "   ",
                "path": "/repo/src/fallback.rs",
                "oldString": "a",
                "newString": "b"
            }
        });
        timeline.push_item(serde_json::from_value(item).unwrap(), "", None);
        let (path, _) = recorded_edit(&timeline.rows[0]).expect("fallback path");
        assert_eq!(path, "/repo/src/fallback.rs");
    }

    #[test]
    fn show_restores_scroll_fade_strength() {
        let ctx = Context::default();
        let palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut timeline = AgentTimeline::new("agent");
        edit(&mut timeline, "e1", "completed", "a", "b");
        let mut after_strength = -1.0;
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                ..Default::default()
            },
            |ui| {
                ui.spacing_mut().scroll.fade.strength = 0.75;
                show(ui, &palette, 1, "/repo", &timeline.rows);
                after_strength = ui.spacing().scroll.fade.strength;
            },
        );
        output.textures_delta.clear();
        assert!((after_strength - 0.75).abs() < 1e-6);
    }
}
