use crate::board::{Attachment, AttachmentKind, Extra, Post, Reference, append_markdown};
use crate::icons::Icon;
use crate::protocol::WorkspaceDescriptor;
use crate::state::{AgentEntry, AgentTimeline, TimelineRowKind};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    ButtonKind, MenuRow, TextButton, menu_caption, menu_row, menu_separator, middle_elided_galley,
    muted, paint_icon, paint_spinner, tooltip, truncated_galley,
};
use egui::{Color32, CornerRadius, FontId, Id, Stroke, StrokeKind, Ui};
use fastframe_fonts::Weight;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

type Cut = fn(&egui::Painter, &str, FontId, Color32, f32) -> Arc<egui::Galley>;

fn box_radius(p: &Palette) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    }
}

pub(super) fn render_extras(ui: &mut Ui, p: &Palette, extras: &[Extra], root: Option<&str>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    for extra in extras {
        match extra {
            Extra::InvalidAttachment => {
                ui.label(muted(p, "Broken attachment link"));
            }
            Extra::Reference { label, target } => {
                let icon = match target {
                    Reference::Board { post: None, .. } => Icon::SquareKanban,
                    Reference::Conversation { row: None, .. } => Icon::MessageSquare,
                    _ => Icon::Link,
                };
                if chip(ui, p, icon, label, true, truncated_galley).clicked() {
                    crate::board::request_reference(ui.ctx(), target.clone());
                }
            }
            Extra::Attachment(file) => {
                if file.kind() == AttachmentKind::Image
                    && let Some(root) = root
                {
                    thumbnail(ui, p, root, file);
                }
                attachment_chip(ui, p, file, root);
            }
        }
    }
}

/// `cut` lays out the label in the width that is left.
fn chip(ui: &mut Ui, p: &Palette, icon: Icon, label: &str, enabled: bool, cut: Cut) -> egui::Response {
    let button = |label| TextButton::new(ButtonKind::Secondary, label).icon(icon).enabled(enabled);
    let room = (ui.available_width() - button("").width(ui)).max(1.0);
    let cut = cut(ui.painter(), label, ui_font(Weight::Medium, 13.0), Color32::PLACEHOLDER, room);
    let shown: String = cut.rows.iter().map(|row| row.text()).collect();
    let response = button(&shown).show(ui, p);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled && ui.is_enabled(), label)
    });
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    if shown == label { response } else { tooltip(response, p, label, None) }
}

pub(super) fn attachment_chip(ui: &mut Ui, p: &Palette, file: &Attachment, root: Option<&str>) {
    let icon = match file.kind() {
        AttachmentKind::Image => Icon::Image,
        AttachmentKind::Audio => Icon::Volume2,
        AttachmentKind::Video => Icon::CirclePlay,
        AttachmentKind::Document => Icon::FileText,
        AttachmentKind::File => Icon::File,
    };
    let label = format!(
        "{} · {}",
        file.name,
        crate::diff_cache::format_file_size(file.size)
    );
    let button = chip(ui, p, icon, &label, root.is_some(), middle_elided_galley);
    if root.is_none() {
        button
            .on_disabled_hover_text("Open this board on its workspace host to access attachments");
    } else if button.clicked()
        && let Some(root) = root
    {
        let external = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let file = file.clone();
        let root = root.to_owned();
        let ctx = ui.ctx().clone();
        let worker_ctx = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("open board attachment".into())
            .spawn(move || {
                let result = file.resolve(&root).and_then(|path| {
                    if external {
                        crate::browser::open_external_url(&crate::browser::path_to_file_url(&path))
                    } else {
                        crate::browser::open_local_file_in_app(&worker_ctx, path, None);
                        Ok(())
                    }
                });
                if let Err(err) = result {
                    let toast = Toast::failed(format!("Could not open {}", file.name)).detail(err);
                    crate::browser::request_toast(&worker_ctx, toast);
                }
            })
        {
            crate::browser::request_toast(&ctx, Toast::failed("Could not open attachment").detail(err));
        }
    }
}

fn thumbnail(ui: &mut Ui, p: &Palette, root: &str, file: &Attachment) {
    let max = crate::media::BOARD_THUMBNAIL_BOUNDS;
    let bounds = egui::vec2(ui.available_width().min(max.x), max.y);
    let rect = egui::Rect::from_min_size(ui.cursor().min, bounds);
    if !ui.is_rect_visible(rect) {
        ui.allocate_space(bounds);
        return;
    }
    ui.allocate_ui_with_layout(bounds, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_height(bounds.y);
        match thumbnail_path(ui.ctx(), root, file, None).get() {
            Some(Ok(path)) => crate::media::show_board_thumbnail(ui, p, path, &file.name, bounds),
            Some(Err(error)) => {
                let (box_rect, resp) = ui.allocate_exact_size(bounds, egui::Sense::hover());
                ui.painter().rect(
                    box_rect,
                    box_radius(p),
                    p.surface1,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
                let mut inner = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(box_rect.shrink(8.0))
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                );
                inner.add_space(((box_rect.height() - ui_row(48.0)) * 0.5).max(4.0));
                let (icon_rect, _) = inner.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
                paint_icon(&inner, Icon::Image, icon_rect.center(), 18.0, p.foreground_extra_muted);
                inner.add_space(4.0);
                inner.add(egui::Label::new(muted(p, "Image unavailable")).truncate());
                tooltip(resp, p, error, None);
            }
            None => {
                let (box_rect, _) = ui.allocate_exact_size(bounds, egui::Sense::hover());
                ui.painter().rect(
                    box_rect,
                    box_radius(p),
                    p.surface1,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
                let mut inner = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(box_rect.shrink(8.0))
                        .layout(egui::Layout::top_down(egui::Align::Center)),
                );
                inner.add_space(((box_rect.height() - ui_row(44.0)) * 0.5).max(4.0));
                let (spin_rect, _) = inner.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                paint_spinner(inner.painter(), spin_rect.center(), 7.0, p.foreground_muted, inner.input(|i| i.time));
                if crate::motion::is_on() {
                    inner.ctx().request_repaint();
                }
                inner.add_space(4.0);
                inner.add(egui::Label::new(muted(p, "Loading image")).truncate());
            }
        }
    });
}

type ResolvedPath = Arc<OnceLock<Result<PathBuf, String>>>;
type PreviewPaths = VecDeque<((String, Attachment), ResolvedPath)>;

fn thumbnail_path(
    ctx: &egui::Context,
    root: &str,
    file: &Attachment,
    warm: Option<f32>,
) -> ResolvedPath {
    let id = Id::unique("board preview paths");
    let (result, start) = ctx.data_mut(|data| {
        let paths = data.get_temp_mut_or_default::<PreviewPaths>(id);
        if let Some((_, path)) = paths
            .iter()
            .find(|((cwd, attachment), _)| cwd == root && attachment == file)
        {
            return (path.clone(), false);
        }
        let path = ResolvedPath::default();
        if paths.len() == 128 {
            paths.pop_front();
        }
        paths.push_back(((root.to_owned(), file.clone()), path.clone()));
        (path, true)
    });
    if start {
        let root = root.to_owned();
        let file = file.clone();
        let path = result.clone();
        let worker_ctx = ctx.clone();
        let resolve = move || {
            let _ = path.set(file.resolve(&root));
            if let (Some(scale), Some(Ok(path))) = (warm, path.get()) {
                warm_thumbnail(&worker_ctx, path, scale);
            }
            crate::media::wake_preview_panes(&worker_ctx);
        };
        if warm.is_some() {
            if !crate::prefetch::submit(resolve) {
                ctx.data_mut(|data| {
                    data.get_temp_mut_or_default::<PreviewPaths>(id)
                        .retain(|(_, path)| !Arc::ptr_eq(path, &result));
                });
            }
        } else if let Err(error) = std::thread::Builder::new()
            .name("board thumbnail path".into())
            .spawn(resolve)
        {
            let _ = result.set(Err(error.to_string()));
        }
    } else if let (Some(scale), Some(Ok(path))) = (warm, result.get()) {
        warm_thumbnail(ctx, path, scale);
    }
    result
}

const THREAD_PREFETCH_REPLIES: usize = 8;
const THREAD_PREFETCH_EXTRAS: usize = 16;
const THREAD_PREFETCH_IMAGES: usize = 4;

fn hover_thumbnails<'a>(
    post: &'a Post,
    replies: impl Iterator<Item = &'a Post>,
) -> impl Iterator<Item = &'a Attachment> {
    std::iter::once(post)
        .chain(replies.take(THREAD_PREFETCH_REPLIES))
        .filter_map(|post| post.rich_body.as_deref())
        .flat_map(|(_, extras)| extras.iter().take(THREAD_PREFETCH_EXTRAS))
        .filter_map(|extra| match extra {
            Extra::Attachment(file)
                if file.size <= crate::media::MAX_HOVER_IMAGE_BYTES
                    && crate::ui::explorer::is_raster_image_path(&file.name) =>
            {
                Some(file)
            }
            _ => None,
        })
        .take(THREAD_PREFETCH_IMAGES)
}

pub(super) fn prefetch_thread<'a>(
    ui: &Ui,
    root: &str,
    post: &'a Post,
    replies: impl Iterator<Item = &'a Post>,
) {
    for file in hover_thumbnails(post, replies) {
        thumbnail_path(ui.ctx(), root, file, Some(ui.pixels_per_point()));
    }
}

fn warm_thumbnail(ctx: &egui::Context, path: &std::path::Path, scale: f32) {
    crate::media::prefetch_local_thumbnail(
        ctx,
        format!("file://{}", path.display()),
        crate::media::BOARD_THUMBNAIL_BOUNDS,
        scale,
    );
}

pub(super) struct ReferencePicker<'a> {
    pub workspace: &'a str,
    pub workspaces: &'a HashMap<String, WorkspaceDescriptor>,
    pub agents: &'a HashMap<String, AgentEntry>,
    pub timelines: &'a HashMap<String, AgentTimeline>,
    pub posts: &'a [Post],
}

impl ReferencePicker<'_> {
    pub fn show(&self, ui: &mut Ui, p: &Palette, draft: &mut String) {
        let trigger = TextButton::new(ButtonKind::Secondary, "Link")
            .icon(Icon::Link)
            .show(ui, p);
        egui::Popup::menu(&trigger).gap(4.0).show(|ui| {
            let max_w = (ui.ctx().content_rect().width() - 24.0).clamp(180.0, ui_row(300.0));
            ui.set_width(max_w);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().max_height(ui_row(330.0)).show(ui, |ui| self.choices(ui, p, draft));
        });
    }

    fn choices(&self, ui: &mut Ui, p: &Palette, draft: &mut String) {
        let current = self.workspaces.get(self.workspace);
        let in_project = |id: &str| {
            id == self.workspace
                || current
                    .zip(self.workspaces.get(id))
                    .is_some_and(|(current, other)| {
                        match (&current.project_id, &other.project_id) {
                            (Some(current), Some(other)) => current == other,
                            _ => current.project_root_path.as_deref().is_some_and(|root| {
                                !root.is_empty() && other.project_root_path.as_deref() == Some(root)
                            }),
                        }
                    })
        };
        // `shown` is the row, `label` the text of the link.
        let pick = |ui: &mut Ui, draft: &mut String, icon, shown: &str, label: &str, target: Reference| {
            if menu_row(ui, p, MenuRow { icon: Some(icon), label: shown, ..Default::default() }).clicked() {
                append_markdown(draft, &target.markdown(label));
                ui.close();
            }
        };

        let mut boards: Vec<_> = self
            .workspaces
            .iter()
            .filter(|(id, _)| in_project(id))
            .collect();
        boards.sort_by_key(|(id, ws)| (ws.title_across_projects(), id.as_str()));
        let mut has_any = false;
        if !boards.is_empty() {
            has_any = true;
            menu_caption(ui, p, "Boards");
            for (id, ws) in boards {
                let title = ws.title_across_projects();
                pick(
                    ui,
                    draft,
                    Icon::SquareKanban,
                    title,
                    &format!("{title} board"),
                    Reference::Board {
                        workspace: id.clone(),
                        post: None,
                    },
                );
            }
        }

        if !self.posts.is_empty() {
            if has_any {
                menu_separator(ui, p);
            }
            has_any = true;
            menu_caption(ui, p, "Recent posts");
            for post in self.posts.iter().rev().take(10) {
                let summary = crate::display::single_line_summary(&post.text, 45);
                let label = if summary.is_empty() {
                    format!("Post #{}", post.display_number())
                } else {
                    format!("#{} · {summary}", post.display_number())
                };
                pick(
                    ui,
                    draft,
                    Icon::Link,
                    &label,
                    &label,
                    Reference::Board {
                        workspace: self.workspace.to_owned(),
                        post: Some(post.id),
                    },
                );
            }
        }

        let mut agents: Vec<_> = self
            .agents
            .iter()
            .filter(|(_, agent)| {
                agent.snapshot.archived_at.is_none()
                    && agent
                        .snapshot
                        .workspace_id
                        .as_deref()
                        .is_some_and(in_project)
            })
            .collect();
        agents.sort_by_key(|(id, agent)| (agent.snapshot.display_title(), id.as_str()));
        if !agents.is_empty() {
            if has_any {
                menu_separator(ui, p);
            }
            has_any = true;
            menu_caption(ui, p, "Conversations");
        }
        for (id, agent) in agents {
            let title = agent.snapshot.display_title();
            pick(
                ui,
                draft,
                Icon::MessageSquare,
                title,
                title,
                Reference::Conversation {
                    agent: id.clone(),
                    row: None,
                },
            );
            if let Some(timeline) = self.timelines.get(id) {
                let messages = timeline.rows.iter().rev().filter_map(|row| {
                    let text = match &row.kind {
                        TimelineRowKind::User { text, .. } => text,
                        TimelineRowKind::Assistant { md, .. } => &md.source,
                        _ => return None,
                    };
                    Some((row.id, text))
                });
                for (row, text) in messages.take(2) {
                    let summary = crate::display::single_line_summary(text, 40);
                    if summary.is_empty() {
                        continue;
                    }
                    pick(
                        ui,
                        draft,
                        Icon::Link,
                        &summary,
                        &format!("{title} · {summary}"),
                        Reference::Conversation {
                            agent: id.clone(),
                            row: Some(row),
                        },
                    );
                }
            }
        }
        if !has_any {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.label(muted(p, "Nothing to link yet"));
                });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_thumbnail_path_cache_reuses_the_same_resolution() {
        let file = Attachment::stage("/unused", "image.png", b"test").unwrap();
        let ctx = egui::Context::default();
        let first = thumbnail_path(&ctx, "/unused/workspace-a", &file, None);
        let hit = thumbnail_path(&ctx, "/unused/workspace-a", &file, None);
        let other_workspace = thumbnail_path(&ctx, "/unused/workspace-b", &file, None);
        assert!(Arc::ptr_eq(&first, &hit));
        assert!(!Arc::ptr_eq(&first, &other_workspace));
    }
}

#[cfg(test)]
#[test]
fn board_prefetch_thread_thumbnail_work_is_bounded() {
    let path = |n: usize| format!(".paseo/board-attachments/{}/image-{n}.png", "a".repeat(64));
    let post = |n: usize, size: u64| {
        let mut post = Post {
            text: format!("![image]({} \"hexu-ui-attachment:{size}\")", path(n)),
            ..Default::default()
        };
        post.read_time();
        post
    };
    let root = post(0, crate::media::MAX_HOVER_IMAGE_BYTES + 1);
    let replies: Vec<_> = (1..20).map(|n| post(n, n as u64)).collect();
    assert_eq!(
        hover_thumbnails(&root, replies.iter())
            .map(|image| image.size)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4],
    );
    let mut replies = vec![Post::default(); THREAD_PREFETCH_REPLIES];
    replies.push(post(9, 9));
    assert_eq!(hover_thumbnails(&root, replies.iter()).count(), 0);
}
