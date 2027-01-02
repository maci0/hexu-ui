//! Right-click context menu for clickable links in Markdown and UI controls.

use crate::browser::{
    self, is_browser_file_path, is_image_file_path, linked_file_if, open_external_file,
    open_external_url, open_file_in_built_in_browser_async, open_link_in_built_in_browser,
    parse_line_anchor, safe_web_url,
};
use crate::clipboard::write_clipboard_text;
use crate::config::LinkOpenTarget;
use crate::icons::{FileIcon, Icon};
use crate::markdown::InlineSpan;
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{
    FxHasher, MenuRow, context_menu, menu_note, menu_row, menu_separator, submenu_row,
};
use egui::{Id, Pos2, Response, Ui};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

const LINK_MENU_MIN_WIDTH: f32 = 150.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkMenuKind {
    Web(String),
    Mailto(String),
    File {
        path: PathBuf,
        raw: String,
        is_html: bool,
    },
    CopyOnly(String),
}

impl LinkMenuKind {
    /// Classifies a link without performing filesystem I/O on the UI thread.
    pub(crate) fn classify(raw: &str, cwd: Option<&str>) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.chars().any(char::is_control) {
            return Some(Self::CopyOnly(trimmed.to_owned()));
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(match safe_web_url(trimmed) {
                Some(url) => Self::Web(url),
                None => Self::CopyOnly(trimmed.to_owned()),
            });
        }
        if lower.starts_with("mailto:") {
            let has_recipient = !trimmed["mailto:".len()..].trim().is_empty();
            return Some(if has_recipient {
                Self::Mailto(trimmed.to_owned())
            } else {
                Self::CopyOnly(trimmed.to_owned())
            });
        }
        if lower.starts_with("file://") {
            return Some(match linked_file_if(trimmed, cwd, |_| false) {
                Some(path) => Self::File {
                    is_html: is_html_path(&path),
                    path,
                    raw: trimmed.to_owned(),
                },
                None => Self::CopyOnly(trimmed.to_owned()),
            });
        }
        if trimmed.starts_with('#') {
            return Some(Self::CopyOnly(trimmed.to_owned()));
        }
        // "README.md" could be a host, but a link to a file beside it is likelier.
        let has_file_name = |path: &Path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            !trimmed.contains('/') && FileIcon::for_name(name) != FileIcon::File
        };
        if let Some(path) = linked_file_if(trimmed, cwd, has_file_name) {
            return Some(Self::File {
                is_html: is_html_path(&path),
                path,
                raw: trimmed.to_owned(),
            });
        }
        if let Some(url) = safe_web_url(trimmed) {
            return Some(Self::Web(url));
        }
        Some(Self::CopyOnly(trimmed.to_owned()))
    }
}

/// `path` as seen from the folder `cwd`, if it is in there.
fn path_within(path: &Path, cwd: &str) -> Option<String> {
    let relative = path.strip_prefix(cwd).ok().filter(|_| !cwd.is_empty())?;
    let relative = relative.to_string_lossy();
    (!relative.is_empty()).then(|| relative.into_owned())
}

fn is_html_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// Renders the link context menu rows for `raw` (relative to `cwd` for local paths).
pub(crate) fn show_link_menu_rows(ui: &mut Ui, p: &Palette, raw: &str, cwd: Option<&str>) {
    let Some(kind) = LinkMenuKind::classify(raw, cwd) else {
        return;
    };
    let copy_raw = raw.trim();
    match kind {
        LinkMenuKind::Web(url) => {
            let default_target = browser::link_open_target(ui.ctx());
            let row = |icon, target: LinkOpenTarget| MenuRow {
                icon: Some(icon),
                label: target.label(),
                detail: if target == default_target { "Default" } else { "" },
                detail_at_edge: true,
                announce_detail: true,
                ..Default::default()
            };
            submenu_row(ui, p, Icon::ExternalLink, "Open in", |ui| {
                if menu_row(ui, p, row(Icon::Globe, LinkOpenTarget::BuiltInBrowser)).clicked()
                    && let Err(err) = open_link_in_built_in_browser(ui.ctx(), &url)
                {
                    log::warn!("failed to open link in built-in browser {url}: {err}");
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
                }
                if menu_row(ui, p, row(Icon::ExternalLink, LinkOpenTarget::ExternalBrowser)).clicked()
                    && let Err(err) = open_external_url(&url)
                {
                    log::warn!("failed to open external link {url}: {err}");
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
                }
                menu_separator(ui, p);
                let settings = MenuRow {
                    icon: Some(Icon::Settings),
                    label: "Settings",
                    ..Default::default()
                };
                if menu_row(ui, p, settings).clicked() {
                    crate::ui::settings::request_open_links_settings(ui.ctx());
                }
            });
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), copy_raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
        LinkMenuKind::Mailto(url) => {
            let open = MenuRow {
                icon: Some(Icon::ExternalLink),
                label: "Open externally",
                ..Default::default()
            };
            if menu_row(ui, p, open).clicked()
                && let Err(err) = open_external_url(&url)
            {
                log::warn!("failed to open mailto link {url}: {err}");
                browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
            }
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), copy_raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
        LinkMenuKind::File { path, raw, is_html } => {
            let anchor = parse_line_anchor(&raw);
            let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty());
            if browser::is_remote_host(ui.ctx()) {
                menu_note(ui, p, "Remote host file");
            } else if is_html {
                submenu_row(ui, p, Icon::ExternalLink, "Open in", |ui| {
                    let built_in = MenuRow {
                        icon: Some(Icon::Globe),
                        label: LinkOpenTarget::BuiltInBrowser.label(),
                        detail: "Default",
                        detail_at_edge: true,
                        announce_detail: true,
                        ..Default::default()
                    };
                    if menu_row(ui, p, built_in).clicked() {
                        open_file_in_built_in_browser_async(ui.ctx(), path.clone());
                    }
                    let external = MenuRow {
                        icon: Some(Icon::ExternalLink),
                        label: LinkOpenTarget::ExternalBrowser.label(),
                        ..Default::default()
                    };
                    if menu_row(ui, p, external).clicked()
                        && let Err(err) = open_external_file(&path)
                    {
                        log::warn!("failed to open file externally {}: {err}", path.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the file").detail(err));
                    }
                    let preview = MenuRow {
                        icon: Some(Icon::Eye),
                        label: "Preview",
                        ..Default::default()
                    };
                    if menu_row(ui, p, preview).clicked() {
                        crate::markdown::request_file_preview_at(ui.ctx(), path.clone(), anchor);
                    }
                });
                if let Some(parent) = parent {
                    let folder = MenuRow {
                        icon: Some(Icon::FolderOpen),
                        label: "Open folder",
                        ..Default::default()
                    };
                    if menu_row(ui, p, folder).clicked()
                        && let Err(err) = open_external_file(parent)
                    {
                        log::warn!("failed to open folder {}: {err}", parent.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the folder").detail(err));
                    }
                }
            } else {
                let is_img = is_image_file_path(&path);
                let is_browser = is_browser_file_path(&path);
                let preview = MenuRow {
                    icon: Some(if is_img {
                        Icon::Image
                    } else if is_browser {
                        Icon::Globe
                    } else {
                        Icon::Eye
                    }),
                    label: if is_img || is_browser {
                        "Open in app"
                    } else {
                        "Open preview"
                    },
                    ..Default::default()
                };
                if menu_row(ui, p, preview).clicked() {
                    browser::open_local_file_in_app(ui.ctx(), path.clone(), anchor);
                }
                let external = MenuRow {
                    icon: Some(Icon::ExternalLink),
                    label: "Open externally",
                    ..Default::default()
                };
                if menu_row(ui, p, external).clicked()
                    && let Err(err) = open_external_file(&path)
                {
                    log::warn!("failed to open file externally {}: {err}", path.display());
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the file").detail(err));
                }
                if let Some(parent) = parent {
                    let folder = MenuRow {
                        icon: Some(Icon::FolderOpen),
                        label: "Open folder",
                        ..Default::default()
                    };
                    if menu_row(ui, p, folder).clicked()
                        && let Err(err) = open_external_file(parent)
                    {
                        log::warn!("failed to open folder {}: {err}", parent.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the folder").detail(err));
                    }
                }
            }
            menu_separator(ui, p);
            let path_text = path.to_string_lossy().into_owned();
            let copy_path = MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy path",
                ..Default::default()
            };
            if menu_row(ui, p, copy_path).clicked() {
                write_clipboard_text(ui.ctx(), &path_text);
                browser::request_toast(ui.ctx(), Toast::done("Copied path"));
            }
            if let Some(relative) = cwd.and_then(|cwd| path_within(&path, cwd)) {
                let copy_relative = MenuRow {
                    icon: Some(Icon::Copy),
                    label: "Copy relative path",
                    ..Default::default()
                };
                if menu_row(ui, p, copy_relative).clicked() {
                    write_clipboard_text(ui.ctx(), &relative);
                    browser::request_toast(ui.ctx(), Toast::done("Copied relative path"));
                }
            }
            if raw != path_text {
                let copy_link = MenuRow {
                    icon: Some(Icon::Link),
                    label: "Copy link",
                    ..Default::default()
                };
                if menu_row(ui, p, copy_link).clicked() {
                    write_clipboard_text(ui.ctx(), &raw);
                    browser::request_toast(ui.ctx(), Toast::done("Copied link"));
                }
            }
        }
        LinkMenuKind::CopyOnly(raw) => {
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), &raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
    }
}

/// Attaches the standard link right-click context menu to a standalone clickable link widget.
pub(crate) fn show_link_context_menu(resp: &Response, p: &Palette, url: &str, cwd: Option<&str>) {
    if url.trim().is_empty() {
        return;
    }
    context_menu(resp, |ui| show_link_menu_rows(ui, p, url, cwd));
}

#[derive(Clone, Copy)]
struct ActiveInlineLinkMenu {
    label_id: Id,
    span_idx: usize,
    url_hash: u64,
    popup_id: Id,
    anchor: Pos2,
}

fn hash_url(url: &str) -> u64 {
    let mut h = FxHasher::default();
    url.hash(&mut h);
    h.finish()
}

fn active_inline_menu_id() -> Id {
    Id::unique("hexu_ui_active_inline_link_menu")
}

fn show_inline_popup(
    resp: &Response,
    popup_id: Id,
    anchor: Pos2,
    open_command: Option<egui::SetOpenCommand>,
    p: &Palette,
    url: &str,
    cwd: Option<&str>,
) {
    egui::Popup::menu(resp)
        .id(popup_id)
        .open_memory(open_command)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .at_position(anchor)
        .show(|ui| {
            let max_w = (ui.ctx().content_rect().width() - 16.0).max(1.0);
            ui.set_min_width(LINK_MENU_MIN_WIDTH.min(max_w));
            ui.set_max_width(max_w);
            ui.spacing_mut().item_spacing.y = 0.0;
            show_link_menu_rows(ui, p, url, cwd);
        });
}

/// Manages the right-click context menu for inline Markdown links inside a shared `Label`.
///
/// Returns `true` when this label's link menu was open at the start of the frame or opened now,
/// so the caller suppresses hover tooltips and link clicks while dismissing the menu.
pub(crate) fn show_inline_link_context_menu(
    ui: &Ui,
    resp: &Response,
    p: &Palette,
    spans: &[InlineSpan],
    target: Option<(usize, &str)>,
    cwd: Option<&str>,
) -> bool {
    let ctx = ui.ctx();
    let secondary_clicked = resp.secondary_clicked();
    if !secondary_clicked && !egui::Popup::is_any_open(ctx) {
        return false;
    }

    let active = ctx.data(|d| d.get_temp::<ActiveInlineLinkMenu>(active_inline_menu_id()));
    let was_open_here = active.is_some_and(|a| a.label_id == resp.id && egui::Popup::is_id_open(ctx, a.popup_id));

    if secondary_clicked {
        let Some((span_idx, url)) = target.filter(|(_, url)| !url.trim().is_empty()) else {
            if let Some(prev) = active {
                egui::Popup::close_id(ctx, prev.popup_id);
                ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
            }
            return was_open_here;
        };
        let popup_id = resp.id.with(("link_ctx", span_idx));
        let anchor = resp
            .interact_pointer_pos()
            .or_else(|| resp.hover_pos())
            .unwrap_or_else(|| resp.rect.center());
        if let Some(prev) = active
            && prev.popup_id != popup_id
        {
            egui::Popup::close_id(ctx, prev.popup_id);
        }
        let next = ActiveInlineLinkMenu {
            label_id: resp.id,
            span_idx,
            url_hash: hash_url(url),
            popup_id,
            anchor,
        };
        ctx.data_mut(|d| d.insert_temp(active_inline_menu_id(), next));
        show_inline_popup(
            resp,
            popup_id,
            anchor,
            Some(egui::SetOpenCommand::Bool(true)),
            p,
            url,
            cwd,
        );
        return true;
    }

    let Some(active) = active.filter(|a| a.label_id == resp.id) else {
        return false;
    };
    if !was_open_here {
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
        return false;
    }
    let Some(InlineSpan::Link { url, .. }) = spans.get(active.span_idx) else {
        egui::Popup::close_id(ctx, active.popup_id);
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
        return true;
    };
    if hash_url(url) != active.url_hash {
        egui::Popup::close_id(ctx, active.popup_id);
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
        return true;
    }

    show_inline_popup(
        resp,
        active.popup_id,
        active.anchor,
        if resp.clicked() {
            Some(egui::SetOpenCommand::Bool(false))
        } else {
            None
        },
        p,
        url,
        cwd,
    );
    if !egui::Popup::is_id_open(ctx, active.popup_id) {
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{CachedMarkdown, MdStyle};
    use crate::theme::ThemeKind;
    use egui::{Event, Modifiers, OutputCommand, PointerButton, Rect, Vec2};

    fn run_frame(
        ctx: &egui::Context,
        time: &mut f64,
        events: Vec<Event>,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        *time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 640.0))),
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

    fn pointer_click(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        button: PointerButton,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        // Settle frame so newly opened popups finish their sizing pass.
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body)
    }

    fn hover_settle(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body)
    }

    /// Clicks and returns the release frame's `FullOutput` (which carries `OutputCommand::CopyText`).
    fn primary_click_output(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        )
    }

    fn find_painted_text(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        for clipped in &out.shapes {
            if let Some(pos) = find_text_in_shape(&clipped.shape, needle) {
                return Some(pos);
            }
        }
        None
    }

    fn find_text_in_shape(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == needle => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find_text_in_shape(s, needle)),
            _ => None,
        }
    }

    fn find_text_containing(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        fn in_shape(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(text) => {
                    let full = text.galley.text();
                    let byte_idx = full.find(needle)?;
                    let char_idx = full[..byte_idx].chars().count();
                    let mut seen = 0;
                    for row in &text.galley.rows {
                        if char_idx < seen + row.glyphs.len() {
                            let col = char_idx - seen;
                            let glyph = row.glyphs.get(col)?;
                            let local = Pos2::new(
                                row.pos.x + glyph.pos.x + glyph.advance_width * 0.5,
                                row.pos.y + row.size.y * 0.5,
                            );
                            return Some(text.pos + local.to_vec2());
                        }
                        seen += row.glyphs.len() + usize::from(row.ends_with_newline);
                    }
                    None
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| in_shape(s, needle)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| in_shape(&c.shape, needle))
    }

    fn copied_texts(out: &egui::FullOutput) -> Vec<String> {
        out.platform_output
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn classifies_web_mailto_file_and_unsafe_links_without_filesystem_io() {
        assert_eq!(
            LinkMenuKind::classify("https://maci0.github.io/docs/", None),
            Some(LinkMenuKind::Web("https://maci0.github.io/docs/".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("http://localhost:3000/app", None),
            Some(LinkMenuKind::Web("http://localhost:3000/app".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("example.com/docs", None),
            Some(LinkMenuKind::Web("https://example.com/docs".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("mailto:dev@example.com", None),
            Some(LinkMenuKind::Mailto("mailto:dev@example.com".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("docs/index.html", Some("/repo")),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/repo/docs/index.html"),
                raw: "docs/index.html".into(),
                is_html: true,
            }),
        );
        assert_eq!(
            LinkMenuKind::classify("scripts/bench.py#L12", Some("/repo")),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/repo/scripts/bench.py"),
                raw: "scripts/bench.py#L12".into(),
                is_html: false,
            }),
        );
        for (link, path) in [
            ("docs", "/repo/docs"),
            ("Makefile", "/repo/Makefile"),
            ("README.md", "/repo/README.md"),
            ("README.md#L12", "/repo/README.md"),
            ("limits.ts:12:3", "/repo/limits.ts"),
        ] {
            assert_eq!(
                LinkMenuKind::classify(link, Some("/repo")),
                Some(LinkMenuKind::File { path: path.into(), raw: link.into(), is_html: false }),
            );
        }
        for host in ["example.com", "localhost", "localhost:3000", "example.com/a.md"] {
            let kind = LinkMenuKind::classify(host, Some("/repo"));
            assert!(matches!(kind, Some(LinkMenuKind::Web(_))), "{host}: {kind:?}");
        }
        assert_eq!(
            LinkMenuKind::classify("file:///tmp/report.html", None),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/tmp/report.html"),
                raw: "file:///tmp/report.html".into(),
                is_html: true,
            }),
        );
        for unsafe_or_anchor in [
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "custom://evil.example/path",
            "https://example.com/a\nb",
            "mailto:",
            "#section-1",
        ] {
            assert_eq!(
                LinkMenuKind::classify(unsafe_or_anchor, Some("/repo")),
                Some(LinkMenuKind::CopyOnly(unsafe_or_anchor.into())),
                "must never offer open actions for {unsafe_or_anchor}",
            );
        }
        assert_eq!(LinkMenuKind::classify("   ", None), None);
    }

    #[test]
    fn a_relative_path_is_only_for_files_in_the_folder() {
        let within = |path: &str, cwd| path_within(Path::new(path), cwd);
        assert_eq!(within("/repo/src/a.rs", "/repo").as_deref(), Some("src/a.rs"));
        assert_eq!(within("/repo/src/a.rs", "/repo/").as_deref(), Some("src/a.rs"));
        for (path, cwd) in [("/repo2/a.rs", "/repo"), ("/repo", "/repo"), ("/repo/a.rs", "")] {
            assert_eq!(within(path, cwd), None, "{path} in {cwd:?}");
        }
    }

    #[test]
    fn markdown_link_context_menu_actions_and_default_labels() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text(
            "Visit [Paseo Docs](https://paseo.sh/docs) for details.".into(),
        );
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let link_pos =
            find_text_containing(&out, "Paseo Docs").expect("markdown link should be painted");

        // 1. Right-click opens menu with Open in and Copy link; default is External browser.
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row should show");
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row should show");

        // Hover Open in to show submenu with External browser as the default.
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Built-in browser").is_some());
        let default = find_painted_text(&out, "Default").expect("one browser is the default");
        let external = find_painted_text(&out, "External browser").expect("External browser row");
        assert!((default.y - external.y).abs() < 3.0, "{default:?} {external:?}");
        assert!(find_painted_text(&out, "Settings").is_some());

        // Click Copy link -> emits clipboard command + toast and closes popup.
        run_frame(&ctx, &mut time, vec![Event::PointerMoved(copy_pos)], |ui| {
            md.render(ui, &p, style, None);
        });
        run_frame(
            &ctx,
            &mut time,
            vec![
                Event::PointerMoved(copy_pos),
                Event::PointerButton {
                    pos: copy_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_frame(
            &ctx,
            &mut time,
            vec![
                Event::PointerMoved(copy_pos),
                Event::PointerButton {
                    pos: copy_pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            |ui| md.render(ui, &p, style, None),
        );
        assert_eq!(copied_texts(&out), vec!["https://paseo.sh/docs".to_owned()]);
        assert_eq!(browser::take_pending_toast(&ctx).map(|toast| toast.text()).as_deref(), Some("Copied link"));
        assert!(!egui::Popup::is_any_open(&ctx));

        // 2. Switch default target to Built-in browser and verify that the note moves.
        browser::set_link_open_target(&ctx, LinkOpenTarget::BuiltInBrowser);
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let built_in_pos = find_painted_text(&out, "Built-in browser").expect("Built-in browser row");
        let default = find_painted_text(&out, "Default").expect("one browser is the default");
        assert!((default.y - built_in_pos.y).abs() < 3.0, "{default:?} {built_in_pos:?}");
        assert!(find_painted_text(&out, "External browser").is_some());

        // Click Built-in browser -> queues URL for embedded browser.
        pointer_click(&ctx, &mut time, built_in_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            browser::take_pending_open_in_paseo_browser(&ctx).as_deref(),
            Some("https://paseo.sh/docs"),
        );

        // 3. Open in -> External browser calls scheme-checked external opener.
        let _ = browser::take_test_opened_external();
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let external_pos =
            find_painted_text(&out, "External browser").expect("External browser row");
        pointer_click(&ctx, &mut time, external_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            browser::take_test_opened_external(),
            vec!["https://paseo.sh/docs".to_owned()],
        );

        // 4. Open in -> Settings requests Settings focused on Links.
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let settings_pos = find_painted_text(&out, "Settings").expect("Settings row");
        pointer_click(&ctx, &mut time, settings_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(crate::ui::settings::take_open_links_settings(&ctx));
    }

    #[test]
    fn right_clicking_non_link_text_in_markdown_does_not_open_link_menu() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text(
            "Plain words before [Paseo](https://paseo.sh) link.".into(),
        );
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let plain_pos = find_text_containing(&out, "Plain").expect("plain text painted");
        let out = pointer_click(&ctx, &mut time, plain_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Open in").is_none());
        assert!(find_painted_text(&out, "Copy link").is_none());
        // Non-link markdown text opens the selection context menu instead of the link menu.
        assert!(find_painted_text(&out, "Copy").is_some());
        assert!(find_painted_text(&out, "Select All").is_some());
    }

    #[test]
    fn unsafe_scheme_markdown_link_only_offers_copy_link() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("Click [Danger](javascript:alert(1)) now.".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let link_pos = find_text_containing(&out, "Danger").expect("link painted");
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Open in").is_none());
        assert!(find_painted_text(&out, "Built-in browser").is_none());
        assert!(find_painted_text(&out, "External browser").is_none());
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row");
        let out = primary_click_output(&ctx, &mut time, copy_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(copied_texts(&out), vec!["javascript:alert(1)".to_owned()]);
    }

    #[test]
    fn file_link_context_menu_offers_file_actions_and_copy_path() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md =
            CachedMarkdown::from_text("See [Bench](scripts/bench.py) and [Site](docs/index.html).".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        let script_pos = find_text_containing(&out, "Bench").expect("script link painted");
        let out = pointer_click(&ctx, &mut time, script_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert!(find_painted_text(&out, "Open preview").is_some());
        assert!(find_painted_text(&out, "Open externally").is_some());
        assert!(find_painted_text(&out, "Open folder").is_some());
        let copy_path_pos = find_painted_text(&out, "Copy path").expect("Copy path row");
        assert!(find_painted_text(&out, "Copy link").is_some());

        let out = primary_click_output(&ctx, &mut time, copy_path_pos, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert_eq!(copied_texts(&out), vec!["/repo/scripts/bench.py".to_owned()]);
        assert_eq!(browser::take_pending_toast(&ctx).map(|toast| toast.text()).as_deref(), Some("Copied path"));
    }

    #[test]
    fn standalone_link_widget_context_menu_copies_link() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let link_rect = std::cell::Cell::new(Rect::NOTHING);

        let render = |ui: &mut Ui| {
            let resp = ui.link("Benchmark");
            link_rect.set(resp.rect);
            show_link_context_menu(&resp, &p, "https://example.com/bench", None);
        };

        run_frame(&ctx, &mut time, vec![], render);
        let out = pointer_click(
            &ctx,
            &mut time,
            link_rect.get().center(),
            PointerButton::Secondary,
            render,
        );
        assert!(find_painted_text(&out, "Open in").is_some());
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row");
        let out = primary_click_output(&ctx, &mut time, copy_pos, render);
        assert_eq!(copied_texts(&out), vec!["https://example.com/bench".to_owned()]);
    }

    fn pointer_click_with_modifiers(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        modifiers: Modifiers,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(
            ctx,
            time,
            vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(pos)],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
            ],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::ModifiersChanged(modifiers),
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
            ],
            &mut body,
        )
    }

    #[test]
    fn markdown_file_url_clicks_open_in_app_by_default_and_externally_on_ctrl_or_cmd() {
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-md-file-click-{}",
            browser::new_uuid_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let png_path = root.join("02-autologin-desktop.png");
        image::RgbaImage::from_pixel(24, 16, image::Rgba([80, 180, 240, 255]))
            .save(&png_path)
            .unwrap();
        let notes_path = root.join("notes.md");
        let notes_body: String = (1..=25).map(|n| format!("Line number {n} content\n")).collect();
        std::fs::write(&notes_path, &notes_body).unwrap();
        let script_path = root.join("reset.sh");
        std::fs::write(&script_path, "#!/usr/bin/env bash\necho reset\n").unwrap();

        let png_url = browser::path_to_file_url(&png_path);
        let notes_url = format!("{}#L10-L20", browser::path_to_file_url(&notes_path));
        let script_url = browser::path_to_file_url(&script_path);
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };

        // 1. Normal left-click on file:// PNG opens in-app lightbox, NOT external browser.
        {
            let ctx = egui::Context::default();
            let _ = browser::take_test_opened_external();
            let mut md = CachedMarkdown::from_text(format!("Screenshot: [Desktop]({png_url})"));
            let mut time = 0.0;
            let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
            let pos = find_text_containing(&out, "Desktop").expect("link painted");

            // Hover past egui's tooltip delay (without re-emitting PointerMoved, which resets the
            // hover stillness timer) and verify the clean path + open hint render.
            run_frame(&ctx, &mut time, vec![Event::PointerMoved(pos)], |ui| {
                md.render(ui, &p, style, None);
            });
            time += 0.6;
            let hover_out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
            let hover_out = if find_text_containing(&hover_out, "02-autologin-desktop.png").is_some()
            {
                hover_out
            } else {
                run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None))
            };
            assert!(
                find_text_containing(&hover_out, "02-autologin-desktop.png").is_some(),
                "hover tooltip should display the decoded file path",
            );
            assert!(
                find_text_containing(&hover_out, crate::ui::link_card::file_link_hover_hint()).is_some(),
                "hover tooltip should display the file:// open hint",
            );

            pointer_click_with_modifiers(&ctx, &mut time, pos, Modifiers::NONE, |ui| {
                md.render(ui, &p, style, None);
            });
            crate::media::wait_for_tab_image_worker();
            assert!(crate::media::is_lightbox_open(&ctx));
            assert!(browser::take_test_opened_external().is_empty());
        }

        // 2. Ctrl+Click and Cmd+Click on file:// PNG open externally, NOT lightbox.
        for mods in [Modifiers::CTRL, Modifiers::COMMAND] {
            let ctx = egui::Context::default();
            let _ = browser::take_test_opened_external();
            let mut md = CachedMarkdown::from_text(format!("Screenshot: [Desktop]({png_url})"));
            let mut time = 0.0;
            let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
            let pos = find_text_containing(&out, "Desktop").expect("link painted");
            pointer_click_with_modifiers(&ctx, &mut time, pos, mods, |ui| {
                md.render(ui, &p, style, None);
            });
            crate::media::wait_for_tab_image_worker();
            assert!(!crate::media::is_lightbox_open(&ctx));
            assert_eq!(browser::take_test_opened_external(), vec![png_url.clone()]);
        }

        // 3. Normal click on file:///.../notes.md#L10-L20 opens in-app file preview at line 10..=20.
        {
            let ctx = egui::Context::default();
            let _ = browser::take_test_opened_external();
            let mut md = CachedMarkdown::from_text(format!("Read [Notes]({notes_url})"));
            let mut time = 0.0;
            let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
            let pos = find_text_containing(&out, "Notes").expect("notes link painted");
            pointer_click_with_modifiers(&ctx, &mut time, pos, Modifiers::NONE, |ui| {
                md.render(ui, &p, style, None);
            });
            crate::markdown::wait_for_file_preview_worker();
            let (opened_path, anchor) =
                crate::markdown::file_preview_state_for_test(&ctx).expect("file preview open");
            assert_eq!(opened_path.canonicalize().unwrap(), notes_path.canonicalize().unwrap());
            assert_eq!(
                anchor,
                Some(browser::LineAnchor {
                    start: 10,
                    end: Some(20),
                }),
            );
            let out = run_frame(&ctx, &mut time, vec![], |ui| {
                crate::markdown::show_file_preview(ui.ctx(), &p, style);
            });
            assert!(
                find_text_containing(&out, "Line number 10 content").is_some(),
                "file preview should display line 10 in source view on the opening frame",
            );
            let out = run_frame(&ctx, &mut time, vec![], |ui| {
                crate::markdown::show_file_preview(ui.ctx(), &p, style);
            });
            assert!(
                find_text_containing(&out, "Line number 10 content").is_some(),
                "file preview should keep displaying line 10 in source view",
            );
            assert!(browser::take_test_opened_external().is_empty());
        }

        // 4. Normal click on shell script outside workspace opens in-app preview.
        {
            let ctx = egui::Context::default();
            let _ = browser::take_test_opened_external();
            let mut md = CachedMarkdown::from_text(format!("Run [reset.sh]({script_url})"));
            let mut time = 0.0;
            let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, Some("/other/workspace")));
            let pos = find_text_containing(&out, "reset.sh").expect("script link painted");
            pointer_click_with_modifiers(&ctx, &mut time, pos, Modifiers::NONE, |ui| {
                md.render(ui, &p, style, Some("/other/workspace"));
            });
            crate::markdown::wait_for_file_preview_worker();
            assert!(crate::markdown::is_file_preview_open(&ctx));
            assert!(browser::take_test_opened_external().is_empty());
        }

        // 5. Right-click context menu on file:// PNG offers Open in app / Open externally / Copy path.
        {
            let ctx = egui::Context::default();
            let _ = browser::take_test_opened_external();
            let mut md = CachedMarkdown::from_text(format!("Screenshot: [Desktop]({png_url})"));
            let mut time = 0.0;
            let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
            let pos = find_text_containing(&out, "Desktop").expect("link painted");
            let out = pointer_click(&ctx, &mut time, pos, PointerButton::Secondary, |ui| {
                md.render(ui, &p, style, None);
            });
            let open_in_app_pos =
                find_painted_text(&out, "Open in app").expect("Open in app row for image");
            assert!(find_painted_text(&out, "Open externally").is_some());
            assert!(find_painted_text(&out, "Copy path").is_some());
            pointer_click(&ctx, &mut time, open_in_app_pos, PointerButton::Primary, |ui| {
                md.render(ui, &p, style, None);
            });
            crate::media::wait_for_tab_image_worker();
            assert!(crate::media::is_lightbox_open(&ctx));
            assert!(browser::take_test_opened_external().is_empty());
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn remote_host_file_menu_omits_local_open_actions_and_keeps_copy_actions() {
        let ctx = egui::Context::default();
        browser::set_remote_host(&ctx, true);
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("See [Bench](scripts/bench.py).".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        let pos = find_text_containing(&out, "Bench").expect("link painted");
        let out = pointer_click(&ctx, &mut time, pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert!(find_painted_text(&out, "Remote host file").is_some());
        assert!(find_painted_text(&out, "Open preview").is_none());
        assert!(find_painted_text(&out, "Open externally").is_none());
        assert!(find_painted_text(&out, "Open folder").is_none());
        assert!(find_painted_text(&out, "Copy path").is_some());
        assert!(find_painted_text(&out, "Copy relative path").is_some());
    }

    #[test]
    fn bare_relative_file_menu_omits_open_folder_when_parent_is_empty() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let out = run_frame(&ctx, &mut time, vec![], |ui| {
            show_link_menu_rows(ui, &p, "README.md", None);
        });
        assert!(find_painted_text(&out, "Open preview").is_some());
        assert!(find_painted_text(&out, "Open folder").is_none());
        assert!(find_painted_text(&out, "Copy path").is_some());
    }

    #[test]
    fn inline_link_menu_closes_if_span_url_changes_while_open() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("Visit [Docs](https://example.com/a).".into());
        let mut time = 0.0;
        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let pos = find_text_containing(&out, "Docs").expect("link painted");
        let out = pointer_click(&ctx, &mut time, pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Copy link").is_some());

        // Replace link target while the menu is open; stale menu must close instead of acting on new URL.
        md = CachedMarkdown::from_text("Visit [Docs](https://example.com/b).".into());
        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        assert!(find_painted_text(&out, "Copy link").is_none());
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn clicking_submenu_trigger_or_note_in_inline_menu_keeps_menu_open() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("Visit [Site](docs/index.html).".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, Some("/repo")));
        let pos = find_text_containing(&out, "Site").expect("html link painted");
        let out = pointer_click(&ctx, &mut time, pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        let open_in = find_painted_text(&out, "Open in").expect("Open in row");

        // Clicking the Open in submenu parent row keeps the menu open rather than dismissing it.
        let out = pointer_click(&ctx, &mut time, open_in, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert!(find_painted_text(&out, "Open in").is_some());
        let built_in = find_painted_text(&out, "Built-in browser").expect("Built-in browser row");
        let default = find_painted_text(&out, "Default").expect("HTML submenu marks Built-in browser as Default");
        assert!((default.y - built_in.y).abs() < 3.0);
        assert!(find_painted_text(&out, "External browser").is_some());
        assert!(find_painted_text(&out, "Preview").is_some());
        assert!(find_painted_text(&out, "Folder").is_none(), "Folder belongs at top level as Open folder");
        assert!(find_painted_text(&out, "Open folder").is_some());
    }

    #[test]
    fn bare_html_file_menu_omits_open_folder_when_parent_is_empty() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let out = run_frame(&ctx, &mut time, vec![], |ui| {
            show_link_menu_rows(ui, &p, "index.html", None);
        });
        assert!(find_painted_text(&out, "Open in").is_some());
        assert!(find_painted_text(&out, "Open folder").is_none());
        assert!(find_painted_text(&out, "Copy path").is_some());
    }

    #[test]
    fn narrow_viewport_clamps_inline_link_menu_width() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("Visit [Docs](https://example.com/a).".into());
        let mut time = 0.0;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(140.0, 320.0));
        let mut run = |events: Vec<Event>| {
            time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    md.render(ui, &p, style, None);
                });
            });
            out.textures_delta.clear();
            out
        };
        let out = run(vec![]);
        let pos = find_text_containing(&out, "Docs").expect("link painted");
        run(vec![Event::PointerMoved(pos)]);
        run(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        run(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        let out = run(vec![Event::PointerMoved(pos)]);
        assert!(find_painted_text(&out, "Copy link").is_some());
        let active = ctx
            .data(|d| d.get_temp::<ActiveInlineLinkMenu>(active_inline_menu_id()))
            .expect("inline menu active");
        let popup_rect = ctx.memory(|m| m.area_rect(active.popup_id)).expect("popup rect");
        assert!(
            popup_rect.width() <= screen.width(),
            "narrow popup should stay within screen width: {popup_rect:?}"
        );
    }
}
