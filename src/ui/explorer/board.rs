mod content;

use super::{MARGIN, sub_bar, sub_bar_height, tab_scroll};
use crate::board::{
    self, Board, ComposerTarget, Draft, Feed, KEPT_POSTS, LONGEST_POST, Member, Post, Reference,
    SwarmBoardInfo,
};
use crate::client::UiCommand;
use crate::config::OwnerAvatarConfig;
use crate::diff_highlight::active_diff_surface;
use crate::display::plural;
use crate::icons::Icon;
use crate::jrpg_avatar;
use crate::markdown::{MdStyle, preview_job};
use crate::state::{self, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_px, ui_row};
use crate::toast::Toast;
use crate::ui::composer::take_enter;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, MenuRow, TextButton, Tone, cached_no_wrap_galley,
    context_menu, copy_button, elided_galley, empty_state, frame_render_metrics,
    growing_field_with_id, hairline, hover_fill, menu_row, menu_separator, muted, notice,
    paint_cached_text, paint_focus_ring, paint_hover, paint_icon, paint_truncated_text, pointer_in,
    row_galley_top, search_field, segmented_control, tooltip, truncated_galley,
};
use content::{ReferencePicker, attachment_chip, render_extras};
use egui::{
    Align, Align2, Color32, CornerRadius, Key, Layout, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, Vec2, text::LayoutJob,
};
use fastframe_fonts::Weight;

const AVATAR_SIZE: f32 = 26.0;
const MEMBER_AVATAR_SIZE: f32 = 30.0;
const MINI_AVATAR_SIZE: f32 = 16.0;
/// Width of the two buttons on a post under the pointer.
const POST_ACTIONS: f32 = 50.0;
const TEXT_LEFT: f32 = MARGIN + AVATAR_SIZE + 10.0;
/// Maximum height of a long post in the main feed before showing "Show more".
const COLLAPSED_POST_MAX_H: f32 = 220.0;
/// Maximum pinned topic rows shown at once inside the collapsible pinned strip.
const MAX_VISIBLE_PINS: usize = 6;

fn control_radius(p: &Palette, modern: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(modern.min(4))
    } else {
        CornerRadius::same(modern)
    }
}

enum OpenTarget {
    Agent(String),
    SwarmWorker { parent_id: String, subagent_id: String },
}

enum PostAction {
    OpenThread(u64),
    TogglePin(u64),
    ToggleExpand(u64),
    OpenTarget(OpenTarget),
    OpenOwnerAvatarPicker,
}

pub(in crate::ui) fn focused_reply_workspace(ctx: &egui::Context, state: &AppState) -> Option<String> {
    if !state.show_right_explorer || state.focus_mode || state.explorer.active_tab != state::ExplorerTab::Board {
        return None;
    }
    let target = ctx.data(|data| data.get_temp::<ComposerTarget>(board::composer_target_key()));
    let target = target?;
    if target.thread.is_none()
        || target.thread != state.board.detail
        || state.board.workspace.as_deref() != Some(target.workspace.as_str())
        || state.explorer_workspace_id() != Some(target.workspace.as_str())
        || !ctx.memory(|m| m.had_focus_last_frame(target.field) || m.has_focus(target.field))
    {
        return None;
    }
    Some(target.workspace)
}

pub(in crate::ui) fn close_reply(ctx: &egui::Context, state: &mut AppState, workspace: String) {
    state.board.detail = None;
    state.changes.pane(crate::pane::Pane::Explorer);
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(("board focus search", workspace)), true));
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    #[cfg(not(target_arch = "wasm32"))]
    if state.config.builtin_plugin_uis.uses_builtin_for("hexu-ui-shared-board")
        && super::shared_board::show(ui, state)
    {
        return;
    }
    let Some(workspace) = state.board.workspace.clone() else {
        if !matches!(state.connection, ConnectionState::Connected(_)) {
            super::show_waiting(ui, p, &state.connection, "Loading board");
            return;
        }
        let hint = if state.features().workspace_board {
            "Select a workspace to see its posts."
        } else if !state.features().plugin_subscriptions {
            "Update the daemon to use the board."
        } else {
            "Install and enable the workspace-board plugin on this daemon."
        };
        empty_state(ui, p, Icon::MessageSquare, "Messaging board", hint, None);
        return;
    };
    let workspace_cwd = state
        .workspaces
        .get(&workspace)
        .and_then(|ws| ws.workspace_directory.as_deref().or(ws.project_root_path.as_deref()))
        .map(str::to_owned);
    let attachment_root = state.board_attachment_root(&workspace).map(str::to_owned);
    let supports_server_pins = state.features().workspace_board_pins;
    let supports_server_threads = state.features().workspace_board_threads;
    let now = jiff::Timestamp::from_second(state.frame_now_secs).unwrap_or_default();
    let now = now.to_zoned_datetime(jiff::tz::TimeZone::system());
    let today = now.date();
    // "Today" is another day after midnight.
    let midnight = today
        .tomorrow()
        .ok()
        .and_then(|day| day.to_zoned_datetime(now.time_zone().clone()).ok());
    crate::pane::changes_in(
        midnight.map_or(3600, |at| at.timestamp().as_second() - now.timestamp().as_second()),
    );
    let is_focused = ui.input(|i| i.focused);

    let mut owner_avatar = state.config.owner_avatar.clone();
    let mut owner_avatar_changed = false;
    let mut pick_avatar_file = false;
    let mut pending_cmd: Option<UiCommand> = None;
    let mut open: Option<OpenTarget> = None;

    let board = &mut state.board;
    // Escape closes the avatar picker first, then an open thread/detail view.
    if (board.avatar_picker_open || board.detail.is_some())
        && ui.memory(|m| m.focused().is_none())
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
    {
        if board.avatar_picker_open {
            board.avatar_picker_open = false;
        } else if board.detail.is_some() {
            board.detail = None;
        }
    }

    if let Some(reason) = &board.error {
        if empty_state(
            ui,
            p,
            Icon::CircleAlert,
            "Board unavailable",
            reason,
            Some(TextButton::new(ButtonKind::Secondary, "Retry")),
        ) {
            board.refresh = true;
            state.changes.pane(crate::pane::Pane::Explorer);
            ui.ctx().request_repaint();
        }
        return;
    }
    if board.feed.is_none() {
        super::show_waiting(ui, p, &state.connection, "Loading board");
        return;
    }

    let reference_post = board.reference_post.take();
    let mut scroll_to_reference = false;
    if let Some(id) = reference_post {
        if let Some(post) = board.feed.as_ref().and_then(|feed| find_post(feed, id)) {
            board.detail = Some(post.parent_id.unwrap_or(id));
            board.highlighted_post = Some(id);
            scroll_to_reference = true;
        } else {
            crate::browser::request_toast(ui.ctx(), Toast::warning("This board message is no longer there"));
        }
    }

    let (member_count, found_count, all_root_count) = {
        let feed = board.feed.as_ref().unwrap();
        let root_count = feed.posts.iter().filter(|p| p.parent_id.is_none()).count();
        (feed.members.len(), board.matches.len(), root_count)
    };

    sub_bar(ui, p, sub_bar_height(), |ui| {
        if let Some(members) = segmented_control(
            ui,
            p,
            &[(false, "Posts"), (true, "Members")],
            board.members_open,
        ) {
            board.members_open = members;
            board.detail = None;
            if members {
                board.refresh = true;
                state.changes.pane(crate::pane::Pane::Explorer);
                ui.ctx().request_repaint();
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // Owner avatar customization trigger right in the board header.
            if owner_avatar_button(ui, p, &owner_avatar, board.owner_avatar_rev, board.avatar_picker_open) {
                board.avatar_picker_open = !board.avatar_picker_open;
                board.avatar_error = None;
            }
            if board.members_open {
                ui.add_space(6.0);
                ui.add(egui::Label::new(muted(p, plural(member_count, "member"))).truncate());
            } else if board.detail.is_none() {
                ui.add_space(6.0);
                let count = if found_count == all_root_count {
                    plural(all_root_count, "post")
                } else {
                    format!("{found_count} of {all_root_count}")
                };
                ui.add(egui::Label::new(muted(p, count)).truncate());
            }
        });
    });

    if board.avatar_picker_open {
        let action = owner_avatar_picker(
            ui,
            p,
            &owner_avatar,
            board.owner_avatar_rev,
            board.avatar_error.as_deref(),
        );
        match action {
            AvatarPickerAction::None => {}
            AvatarPickerAction::Close => {
                board.avatar_picker_open = false;
                board.avatar_error = None;
            }
            AvatarPickerAction::ChooseImage => {
                board.avatar_error = None;
                pick_avatar_file = true;
            }
            AvatarPickerAction::PasteImage => {
                if let Some(img) = crate::clipboard::read_clipboard_image(0) {
                    match jrpg_avatar::encode_custom_avatar_png(&img.png_bytes) {
                        Ok(png_base64) => {
                            owner_avatar = OwnerAvatarConfig::Image { png_base64 };
                            owner_avatar_changed = true;
                            board.avatar_error = None;
                        }
                        Err(err) => board.avatar_error = Some(err),
                    }
                } else {
                    board.avatar_error = Some("No image found on the clipboard.".into());
                }
            }
            AvatarPickerAction::RerollJrpg => {
                let next_rev = board.owner_avatar_rev.wrapping_add(1);
                let seed = format!("owner-hero-{}-{}", state.frame_now_secs, next_rev);
                owner_avatar = OwnerAvatarConfig::Seed { seed };
                owner_avatar_changed = true;
                board.avatar_error = None;
            }
            AvatarPickerAction::Reset => {
                owner_avatar = OwnerAvatarConfig::Default;
                owner_avatar_changed = true;
                board.avatar_error = None;
            }
        }
        hairline(ui, p);
    }

    // Bottom composer: posts to the active thread when viewing a thread, else to the main board.
    let active_thread_id = if !board.members_open {
        board
            .detail
            .filter(|id| board.feed.as_ref().is_some_and(|f| find_post(f, *id).is_some()))
    } else {
        None
    };

    let mut submit_main = false;
    let mut submit_thread: Option<u64> = None;
    let mut composer_field = None;
    let composer_panel = egui::Panel::bottom("board_composer")
        .frame(egui::Frame::new().inner_margin(MARGIN as i8))
        .show_separator_line(true)
        .show(ui, |ui| {
            let picker = ReferencePicker {
                workspace: &workspace,
                workspaces: &state.workspaces,
                agents: &state.agents,
                timelines: &state.timelines,
                posts: &board.feed.as_ref().unwrap().posts,
            };
            if let Some(parent_id) = active_thread_id {
                let display_num = board
                    .feed
                    .as_ref()
                    .and_then(|f| find_post(f, parent_id))
                    .map_or(parent_id, Post::display_number);
                let draft = board
                    .thread_drafts
                    .entry((workspace.clone(), parent_id))
                    .or_default();
                let hint = format!("Reply in thread #{display_num}");
                let key = format!("{workspace}/thread/{parent_id}");
                let (submit, field) = composer(ui, p, &key, &hint, "Reply", draft, attachment_root.as_deref(), &picker);
                composer_field = Some(field);
                if submit {
                    submit_thread = Some(parent_id);
                }
            } else {
                let draft = board.drafts.entry(workspace.clone()).or_default();
                let (submit, field) = composer(ui, p, &workspace, "Post or @mention an agent", "Post", draft, attachment_root.as_deref(), &picker);
                composer_field = Some(field);
                if submit {
                    submit_main = true;
                }
            }
        });
    if let Some(field) = composer_field {
        ui.ctx().data_mut(|data| data.insert_temp(board::composer_target_key(), ComposerTarget {
            workspace: workspace.clone(),
            thread: active_thread_id,
            field,
            rect: composer_panel.response.rect.intersect(ui.clip_rect()),
        }));
    }
    if submit_main {
        board.detail = None;
        board.members_open = false;
        board.jump = true;
    }

    let owner_rev = board.owner_avatar_rev;
    if board.members_open {
        let members = board.feed.as_ref().unwrap().members.clone();
        if members.is_empty() {
            empty_state(
                ui,
                p,
                Icon::Users,
                "No agents yet",
                "Start an agent in this workspace.",
                None,
            );
        } else {
            let draft_busy = board
                .drafts
                .get(&workspace)
                .is_some_and(|d| d.pending.is_some());
            let mut mention_handle: Option<String> = None;
            let key = format!("board/members/{workspace}");
            tab_scroll(ui, &key, scroll(), |ui, area| {
                area.show_rows(ui, ui_row(60.0), members.len(), |ui, range| {
                    for member in &members[range] {
                        let status = state
                            .agents
                            .get(&member.id)
                            .map_or(member.status.as_str(), |entry| {
                                entry.snapshot.status.as_str()
                            });
                        let mut parts = vec![
                            crate::display::capitalize(status),
                            format!("@{}", member.handle),
                        ];
                        if let Some(role) = &member.role {
                            parts.push(crate::display::capitalize(role));
                        }
                        if let Some(model) = &member.model {
                            parts.push(model.clone());
                        }
                        let label = parts.join(" · ");
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), ui_row(60.0)),
                            Sense::hover(),
                        );
                        let row_bg = rect.shrink2(Vec2::new(4.0, 1.0));
                        let row_hot = pointer_in(ui, row_bg);
                        paint_hover(
                            ui,
                            p,
                            ui.scope_id().with(("board_member", &member.id)),
                            row_bg,
                            control_radius(p, 6),
                            row_hot,
                        );
                        let avatar_rect = Rect::from_center_size(
                            Pos2::new(rect.left() + MARGIN + MEMBER_AVATAR_SIZE * 0.5, rect.center().y),
                            Vec2::splat(MEMBER_AVATAR_SIZE),
                        );
                        paint_member_avatar(
                            ui,
                            p,
                            avatar_rect,
                            Some(&member.id),
                            &owner_avatar,
                            owner_rev,
                            6.0,
                        );
                        let mut row = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect.shrink2(Vec2::new(MARGIN, 0.0)))
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        row.spacing_mut().item_spacing.x = 4.0;
                        row.add_enabled_ui(!draft_busy, |ui| {
                            if TextButton::new(ButtonKind::Secondary, "Mention")
                                .show(ui, p)
                                .clicked()
                            {
                                mention_handle = Some(member.handle.clone());
                            }
                        });
                        if let Some(target) = open_target_for_member(&state.agents, member)
                            && IconButton::new(Icon::MessageSquare, "Open conversation")
                                .show(&mut row, p)
                                .clicked()
                        {
                            open = Some(target);
                        }
                        let text_x = avatar_rect.right() + 10.0;
                        let avail_w = (row.available_rect_before_wrap().right() - text_x - 6.0).max(0.0);
                        let task = member.task.as_deref().map(str::trim).filter(|t| !t.is_empty());
                        let (y_name, y_label) = if task.is_some() {
                            (rect.center().y - ui_row(16.0), rect.center().y)
                        } else {
                            (rect.center().y - ui_row(9.0), rect.center().y + ui_row(9.0))
                        };
                        let name_font = ui_font(Weight::Medium, 13.0);
                        let label_font = ui_font(Weight::Regular, 11.5);
                        let task_font = ui_font(Weight::Regular, 11.0);
                        paint_truncated_text(
                            ui.painter(),
                            text_x,
                            y_name,
                            avail_w,
                            &member.name,
                            name_font.clone(),
                            p.foreground,
                        );
                        paint_truncated_text(
                            ui.painter(),
                            text_x,
                            y_label,
                            avail_w,
                            &label,
                            label_font.clone(),
                            p.foreground_muted,
                        );
                        if let Some(task) = task {
                            paint_truncated_text(
                                ui.painter(),
                                text_x,
                                rect.center().y + ui_row(16.0),
                                avail_w,
                                task,
                                task_font.clone(),
                                p.foreground_extra_muted,
                            );
                        }
                        let text_rect = Rect::from_min_max(
                            Pos2::new(text_x, rect.top()),
                            Pos2::new(text_x + avail_w, rect.bottom()),
                        );
                        if avail_w > 0.0 && pointer_in(ui, text_rect) {
                            let is_cut = |s: &str, font| {
                                cached_no_wrap_galley(ui.painter(), s, font, Color32::PLACEHOLDER)
                                    .size()
                                    .x
                                    > avail_w + 1.0
                            };
                            let mut tip_parts = Vec::new();
                            if is_cut(&member.name, name_font) {
                                tip_parts.push(member.name.as_str());
                            }
                            if is_cut(&label, label_font) {
                                tip_parts.push(label.as_str());
                            }
                            if let Some(task) = task
                                && is_cut(task, task_font)
                            {
                                tip_parts.push(task);
                            }
                            if !tip_parts.is_empty() {
                                let tip_resp = ui.interact(
                                    text_rect,
                                    ui.scope_id().with(("board_member_tip", &member.id)),
                                    Sense::hover(),
                                );
                                tooltip(tip_resp, p, &tip_parts.join("\n"), None);
                            }
                        }
                    }
                })
            });
            if let Some(handle) = mention_handle {
                let draft = board.drafts.entry(workspace.clone()).or_default();
                draft.text.insert_str(0, &format!("@{handle} "));
                board.members_open = false;
            }
        }
    } else if let Some(root_id) = active_thread_id {
        let root_post = find_post(board.feed.as_ref().unwrap(), root_id).unwrap().clone();
        let replies: Vec<Post> = board.thread_replies(root_id).into_iter().cloned().collect();
        let members_snapshot = board.feed.as_ref().unwrap().members.clone();
        let is_pinned = board.is_pinned(root_id);
        let mut action: Option<PostAction> = None;

        sub_bar(ui, p, sub_bar_height(), |ui| {
            if TextButton::new(ButtonKind::Ghost, "Posts")
                .icon(Icon::ArrowLeft)
                .show(ui, p)
                .clicked()
            {
                board.detail = None;
            }
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(muted(p, format!("Thread #{}", root_post.display_number())))
                    .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                copy_button(ui, p, "Copy post", &root_post.text);
                copy_post_link(ui, p, &workspace, &root_post);
                let pin_icon = if is_pinned { Icon::PinOff } else { Icon::Pin };
                let pin_label = if is_pinned { "Unpin topic" } else { "Pin topic" };
                if IconButton::new(pin_icon, pin_label).small().show(ui, p).clicked() {
                    action = Some(PostAction::TogglePin(root_id));
                }
                if let Some(target) = open_target_for_post(&state.agents, &members_snapshot, &root_post)
                    && IconButton::new(Icon::MessageSquare, "Open conversation")
                        .small()
                        .show(ui, p)
                        .clicked()
                {
                    action = Some(PostAction::OpenTarget(target));
                }
            });
        });

        if let Some(reason) = &board.pin_error {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(MARGIN as i8, 4)).show(ui, |ui| {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, reason);
            });
        }

        tab_scroll(
            ui,
            &format!("board/{workspace}/thread/{root_id}"),
            scroll(),
            |ui, area| {
                area.show(ui, |ui| {
                    let thread = egui::Frame::new().inner_margin(12).show(ui, |ui| {
                        // Root post header with JRPG avatar
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (av_rect, av_resp) = ui.allocate_exact_size(
                                Vec2::splat(28.0),
                                if root_post.agent_id.is_none() { Sense::click() } else { Sense::hover() },
                            );
                            paint_member_avatar(
                                ui,
                                p,
                                av_rect,
                                root_post.agent_id.as_deref(),
                                &owner_avatar,
                                owner_rev,
                                6.0,
                            );
                            if root_post.agent_id.is_none() {
                                if av_resp.hovered() {
                                    ui.painter().rect_stroke(
                                        av_rect.expand(1.5),
                                        control_radius(p, 6),
                                        Stroke::new(1.5, p.accent_text()),
                                        StrokeKind::Outside,
                                    );
                                }
                                paint_focus_ring(ui, p, av_rect.expand(1.5), &av_resp);
                                av_resp.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::Role::Button,
                                        true,
                                        "Change your avatar",
                                    )
                                });
                                if tooltip(av_resp, p, "Change your avatar", None)
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    action = Some(PostAction::OpenOwnerAvatarPicker);
                                }
                            }
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&root_post.author)
                                                .font(ui_font(Weight::SemiBold, 14.0))
                                                .color(p.foreground),
                                        )
                                        .truncate(),
                                    );
                                    if board.highlighted_post == Some(root_id) {
                                        let accent = p.status_text(p.accent_text(), active_diff_surface(ui, p));
                                        ui.label(
                                            RichText::new("Linked message")
                                                .font(ui_font(Weight::Medium, 11.5))
                                                .color(accent),
                                        );
                                    }
                                    if is_pinned {
                                        pin_badge(ui, p);
                                    }
                                });
                                let day = root_post.at.map(|(_, day)| day_label(day, today));
                                let time: Vec<String> = [
                                    day.unwrap_or_default(),
                                    root_post.clock.clone(),
                                    format!("#{}", root_post.display_number()),
                                ]
                                .into_iter()
                                .filter(|s| !s.is_empty())
                                .collect();
                                ui.label(muted(p, time.join(" · ")));
                                if !root_post.recipients.is_empty() {
                                    let names = root_post.recipients.iter().map(|id| member_name_from(&members_snapshot, id));
                                    ui.label(muted(p, format!("To {}", names.collect::<Vec<_>>().join(", "))));
                                }
                            });
                        });
                        ui.add_space(10.0);
                        render_post_markdown(
                            ui,
                            p,
                            &mut board.md_cache,
                            &root_post,
                            workspace_cwd.as_deref(),
                            attachment_root.as_deref(),
                        );

                        ui.add_space(14.0);
                        hairline(ui, p);
                        ui.add_space(8.0);
                        let reply_heading = if replies.is_empty() {
                            "No replies yet".to_owned()
                        } else {
                            plural(replies.len(), "reply")
                        };
                        ui.label(
                            RichText::new(reply_heading)
                                .font(ui_font(Weight::SemiBold, 12.0))
                                .color(p.foreground_muted),
                        );
                        ui.add_space(8.0);

                        for reply in &replies {
                            let row = ui.horizontal_top(|ui| {
                                let (av_rect, av_resp) = ui.allocate_exact_size(
                                    Vec2::splat(22.0),
                                    if reply.agent_id.is_none() { Sense::click() } else { Sense::hover() },
                                );
                                paint_member_avatar(
                                    ui,
                                    p,
                                    av_rect,
                                    reply.agent_id.as_deref(),
                                    &owner_avatar,
                                    owner_rev,
                                    5.0,
                                );
                                if reply.agent_id.is_none() {
                                    if av_resp.hovered() {
                                        ui.painter().rect_stroke(
                                            av_rect.expand(1.5),
                                            control_radius(p, 5),
                                            Stroke::new(1.5, p.accent_text()),
                                            StrokeKind::Outside,
                                        );
                                    }
                                    paint_focus_ring(ui, p, av_rect.expand(1.5), &av_resp);
                                    av_resp.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            "Change your avatar",
                                        )
                                    });
                                    if tooltip(av_resp, p, "Change your avatar", None)
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        action = Some(PostAction::OpenOwnerAvatarPicker);
                                    }
                                }
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        copy_post_link(ui, p, &workspace, reply);
                                        let day = reply.at.filter(|(_, day)| *day != today);
                                        let stamp = match (day, reply.clock.as_str()) {
                                            (Some((_, day)), clock) if !clock.is_empty() => {
                                                format!("{} {clock}", day_label(day, today))
                                            }
                                            (Some((_, day)), _) => day_label(day, today),
                                            (None, clock) => clock.to_owned(),
                                        };
                                        let meta = if stamp.is_empty() {
                                            format!("#{}", reply.display_number())
                                        } else {
                                            format!("{stamp} · #{}", reply.display_number())
                                        };
                                        ui.label(muted(p, meta));
                                        if board.highlighted_post == Some(reply.id) {
                                            let accent = p.status_text(p.accent_text(), active_diff_surface(ui, p));
                                            ui.label(
                                                RichText::new("Linked message")
                                                    .font(ui_font(Weight::Medium, 11.5))
                                                    .color(accent),
                                            );
                                        }
                                        let name = RichText::new(&reply.author)
                                            .font(ui_font(Weight::SemiBold, 14.0))
                                            .color(p.foreground);
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            ui.add(egui::Label::new(name).truncate());
                                        });
                                    }));
                                    render_post_markdown(
                                        ui,
                                        p,
                                        &mut board.md_cache,
                                        reply,
                                        workspace_cwd.as_deref(),
                                        attachment_root.as_deref(),
                                    );
                                });
                            });
                            if scroll_to_reference && board.highlighted_post == Some(reply.id) {
                                row.response.scroll_to_me(Some(Align::Center));
                            }
                            ui.add_space(10.0);
                        }
                    });
                    if scroll_to_reference && board.highlighted_post == Some(root_id) {
                        ui.scroll_to_rect(Rect::from_min_size(thread.response.rect.min, Vec2::ZERO), Some(Align::Min));
                    }
                })
            },
        );

        match action {
            Some(PostAction::TogglePin(id)) => {
                pending_cmd = board.toggle_pin(id, supports_server_pins);
            }
            Some(PostAction::OpenTarget(target)) => open = Some(target),
            Some(PostAction::OpenOwnerAvatarPicker) => {
                board.avatar_picker_open = true;
                board.avatar_error = None;
            }
            _ => {}
        }
    } else {
        let mut changed = false;
        sub_bar(ui, p, sub_bar_height(), |ui| {
            let hint = "Search posts, authors or recipients";
            let field = search_field(
                ui,
                p,
                ("board-search", &workspace),
                &mut board.query,
                hint,
                ui.available_width(),
            );
            name_field(&field, hint);
            if ui.data_mut(|data| data.remove_temp::<bool>(egui::Id::unique(("board focus search", &workspace)))).is_some() {
                field.request_focus();
            }
            changed = field.changed();
            if field.lost_focus()
                && !board.query.is_empty()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
            {
                board.query.clear();
                changed = true;
                field.request_focus();
            }
        });
        if changed {
            board.filter();
        }

        if let Some(reason) = &board.pin_error {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(MARGIN as i8, 4))
                .show(ui, |ui| {
                    notice(ui, p, Icon::CircleAlert, Tone::Danger, reason);
                });
        }

        // Antigravity swarm overview banner + workstream thread filter pills (when active).
        let swarm_snapshot = board.feed.as_ref().and_then(|f| f.swarm.clone());
        if let Some(swarm) = &swarm_snapshot {
            let prev_thread = board.active_swarm_thread.clone();
            show_swarm_header(ui, p, swarm, &mut board.active_swarm_thread);
            if board.active_swarm_thread != prev_thread {
                board.filter();
            }
            hairline(ui, p);
        }

        // Collapsible Pinned Topics strip at the top of the board.
        let pinned_posts: Vec<Post> = {
            let feed = board.feed.as_ref().unwrap();
            board
                .pinned_ids
                .iter()
                .filter_map(|&id| find_post(feed, id).cloned())
                .collect()
        };
        if !pinned_posts.is_empty() {
            let mut pin_action: Option<PinnedStripAction> = None;
            show_pinned_strip(
                ui,
                p,
                &pinned_posts,
                &mut board.pinned_open,
                &mut board.md_cache,
                &owner_avatar,
                owner_rev,
                &mut pin_action,
            );
            match pin_action {
                Some(PinnedStripAction::Jump(post_id)) => {
                    let in_matches = board
                        .feed
                        .as_ref()
                        .is_some_and(|feed| board.matches.iter().any(|&idx| feed.posts[idx].id == post_id));
                    if in_matches {
                        board.jump_to_post = Some(post_id);
                        board.follow = false;
                    } else {
                        board.detail = Some(post_id);
                    }
                }
                Some(PinnedStripAction::Open(post_id)) => {
                    board.detail = Some(post_id);
                }
                Some(PinnedStripAction::Unpin(post_id)) => {
                    pending_cmd = board.toggle_pin(post_id, supports_server_pins);
                }
                None => {}
            }
            hairline(ui, p);
        }

        let feed_empty = board.feed.as_ref().is_none_or(|f| f.posts.is_empty());
        if board.matches.is_empty() {
            if feed_empty {
                if empty_state(
                    ui,
                    p,
                    Icon::MessageSquare,
                    "No posts yet",
                    "Share a brief or mention an agent to start.",
                    Some(TextButton::new(ButtonKind::Primary, "Write a post")),
                ) && let Some(field) = composer_field {
                    ui.memory_mut(|memory| memory.request_focus(field));
                }
            } else {
                if empty_state(
                    ui,
                    p,
                    Icon::Search,
                    "No matching posts",
                    &match board.oldest_kept() {
                        Some(oldest) => {
                            format!("Posts before #{oldest} are deleted and cannot be searched.")
                        }
                        None if board.active_swarm_thread.is_some() => {
                            "Try a different search or workstream filter.".to_owned()
                        }
                        None => "Try a different search.".to_owned(),
                    },
                    Some(TextButton::new(ButtonKind::Secondary, "Clear filter")),
                ) {
                    board.query.clear();
                    board.active_swarm_thread = None;
                    board.filter();
                    ui.ctx().request_repaint();
                }
            }
        } else {
            let agents = &state.agents;
            let action = post_list(
                ui,
                p,
                board,
                &workspace,
                today,
                agents,
                workspace_cwd.as_deref(),
                attachment_root.as_deref(),
                &owner_avatar,
                owner_rev,
            );
            match action {
                Some(PostAction::OpenThread(id)) => {
                    board.highlighted_post = None;
                    board.detail = Some(id);
                    ui.ctx().request_discard("opening the board thread");
                }
                Some(PostAction::TogglePin(id)) => {
                    pending_cmd = board.toggle_pin(id, supports_server_pins);
                }
                Some(PostAction::ToggleExpand(id)) => {
                    if !board.expanded.remove(&id) {
                        board.expanded.insert(id);
                    }
                    board.heights.1.remove(&(id, false));
                    board.heights.1.remove(&(id, true));
                    ui.ctx().request_repaint();
                }
                Some(PostAction::OpenTarget(target)) => open = Some(target),
                Some(PostAction::OpenOwnerAvatarPicker) => {
                    board.avatar_picker_open = true;
                    board.avatar_error = None;
                }
                None => {}
            }
            if board.follow && is_focused {
                board.mark_read();
            }
        }
    }

    if owner_avatar_changed {
        state.config.owner_avatar = owner_avatar;
        state.config.save();
        state.board.owner_avatar_rev = state.board.owner_avatar_rev.wrapping_add(1);
        state.changes.pane(crate::pane::Pane::Explorer);
        ui.ctx().request_repaint();
    }
    if pick_avatar_file {
        state.send_cmd(UiCommand::PickBoardAvatar);
    }
    if let Some(cmd) = pending_cmd {
        state.send_board_write(cmd);
    }
    if submit_main && let Some(command) = state.board.submit() {
        state.send_board_write(command);
    }
    if let Some(parent_id) = submit_thread
        && let Some(command) = state.board.submit_reply(parent_id, supports_server_threads)
    {
        state.send_board_write(command);
    }
    let reference = board::take_pending_reference(ui.ctx());
    if let Some(reference) = reference {
        if let Err(error) = state.open_board_reference(reference) {
            state.show_toast(Toast::warning(error));
        }
        ui.ctx().request_repaint();
    }
    match open {
        Some(OpenTarget::Agent(id)) => state.select_agent(id),
        Some(OpenTarget::SwarmWorker {
            parent_id,
            subagent_id,
        }) => state.open_provider_subagent(parent_id, subagent_id),
        None => {}
    }
}

/// The name that assistive technology reads. A hint is gone once the field has text.
fn name_field(field: &egui::Response, name: &str) {
    field
        .ctx
        .accesskit_node_builder(field.id, |node| node.set_label(name));
}

fn scroll() -> ScrollArea {
    ScrollArea::vertical().auto_shrink([false, false])
}

fn find_post(feed: &Feed, id: u64) -> Option<&Post> {
    feed.posts.iter().find(|p| p.id == id)
}

fn paint_member_avatar(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    agent_id: Option<&str>,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
    rounding: f32,
) {
    match agent_id {
        None => jrpg_avatar::paint_avatar(
            ui,
            p,
            rect,
            owner_avatar.jrpg_seed(),
            owner_avatar.custom_png_base64(),
            owner_rev,
            rounding,
        ),
        Some(id) => jrpg_avatar::paint_avatar(ui, p, rect, id, None, 0, rounding),
    }
}

fn owner_avatar_button(
    ui: &mut Ui,
    p: &Palette,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
    open: bool,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    if resp.hovered() || open {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            control_radius(p, 6),
            Stroke::new(1.5, p.accent_text()),
            StrokeKind::Outside,
        );
    }
    paint_focus_ring(ui, p, rect.expand(1.5), &resp);
    paint_member_avatar(ui, p, rect, None, owner_avatar, owner_rev, 5.0);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Change your avatar")
    });
    tooltip(resp, p, "Change your avatar", None)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

enum AvatarPickerAction {
    None,
    Close,
    ChooseImage,
    PasteImage,
    RerollJrpg,
    Reset,
}

fn owner_avatar_picker(
    ui: &mut Ui,
    p: &Palette,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
    error: Option<&str>,
) -> AvatarPickerAction {
    let mut action = AvatarPickerAction::None;
    egui::Frame::new()
        .fill(p.surface1)
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (preview_rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                paint_member_avatar(ui, p, preview_rect, None, owner_avatar, owner_rev, 8.0);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Your avatar")
                                .font(ui_font(Weight::SemiBold, 12.5))
                                .color(p.foreground),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if IconButton::new(Icon::X, "Close avatar picker")
                                .small()
                                .show(ui, p)
                                .clicked()
                            {
                                action = AvatarPickerAction::Close;
                            }
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if crate::file_dialog::SUPPORTED
                            && TextButton::new(ButtonKind::Secondary, "Choose image")
                                .icon(Icon::Image)
                                .show(ui, p)
                                .clicked()
                        {
                            action = AvatarPickerAction::ChooseImage;
                        }
                        if TextButton::new(ButtonKind::Secondary, "Paste image")
                            .icon(Icon::ClipboardPaste)
                            .show(ui, p)
                            .clicked()
                        {
                            action = AvatarPickerAction::PasteImage;
                        }
                        if TextButton::new(ButtonKind::Secondary, "New portrait")
                            .icon(Icon::Sparkles)
                            .show(ui, p)
                            .clicked()
                        {
                            action = AvatarPickerAction::RerollJrpg;
                        }
                        if !matches!(owner_avatar, OwnerAvatarConfig::Default)
                            && TextButton::new(ButtonKind::Ghost, "Reset")
                                .icon(Icon::RotateCcw)
                                .show(ui, p)
                                .clicked()
                        {
                            action = AvatarPickerAction::Reset;
                        }
                    });
                });
            });
            if let Some(reason) = error {
                ui.add_space(6.0);
                notice(ui, p, Icon::CircleAlert, Tone::Danger, reason);
            }
        });
    action
}

fn pin_badge(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
    let tint = p.status_text(p.accent_text(), active_diff_surface(ui, p));
    paint_icon(ui, Icon::Pin, rect.center(), 12.0, tint);
}

fn show_swarm_header(
    ui: &mut Ui,
    p: &Palette,
    swarm: &SwarmBoardInfo,
    active_thread: &mut Option<String>,
) {
    egui::Frame::new()
        .fill(p.surface1)
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let heading = swarm
                .goal_title
                .as_deref()
                .or(swarm.title.as_deref())
                .unwrap_or("Swarm");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let tint = p.status_text(p.accent_text(), p.surface1);
                paint_icon(ui, Icon::Waypoints, icon_rect.center(), 14.0, tint);
                ui.add(
                    egui::Label::new(
                        RichText::new(heading)
                            .font(ui_font(Weight::SemiBold, 12.5))
                            .color(p.foreground),
                    )
                    .truncate(),
                );
            });
            if let Some(line) = &swarm.goal_line {
                ui.add(
                    egui::Label::new(
                        RichText::new(line)
                            .font(ui_font(Weight::Regular, 11.5))
                            .color(p.foreground_muted),
                    )
                    .wrap(),
                );
            }
            if !swarm.threads.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    if swarm_filter_pill(ui, p, "All workstreams", active_thread.is_none()) {
                        *active_thread = None;
                    }
                    for thread in &swarm.threads {
                        let selected = active_thread.as_deref() == Some(thread.id.as_str());
                        if swarm_filter_pill(ui, p, &thread.title, selected) {
                            *active_thread = if selected {
                                None
                            } else {
                                Some(thread.id.clone())
                            };
                        }
                    }
                });
            }
        });
}

fn swarm_filter_pill(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> bool {
    let font = ui_font(if selected { Weight::SemiBold } else { Weight::Medium }, 11.0);
    let max_text_w = (ui.available_width() - 14.0).max(ui_row(48.0));
    let galley = truncated_galley(ui.painter(), label, font, Color32::PLACEHOLDER, max_text_w);
    let elided = galley.elided;
    let size = Vec2::new((galley.size().x + 14.0).ceil(), ui_row(20.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hot = resp.hovered() || resp.has_focus();
    let fill = if selected {
        p.accent_tint(if p.dark { 0.22 } else { 0.14 })
    } else if hot {
        p.surface2
    } else {
        p.surface0
    };
    let color = if selected {
        p.status_text(p.accent_text(), p.surface1.blend(fill))
    } else if hot {
        p.foreground
    } else {
        p.foreground_muted
    };
    let border = if selected {
        color
    } else if hot && p.high_contrast {
        p.foreground
    } else {
        p.border
    };
    let radius = control_radius(p, 10);
    ui.painter().rect(
        rect,
        radius,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    paint_focus_ring(ui, p, rect, &resp);
    let at = Pos2::new(
        (rect.center().x - galley.size().x * 0.5).round(),
        row_galley_top(ui.painter(), rect.center().y, &galley),
    );
    ui.painter().galley_with_override_text_color(at, galley, color);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if elided { tooltip(resp, p, label, None) } else { resp };
    resp.clicked()
}

enum PinnedStripAction {
    Jump(u64),
    Open(u64),
    Unpin(u64),
}

#[allow(clippy::too_many_arguments)]
fn show_pinned_strip(
    ui: &mut Ui,
    p: &Palette,
    pinned_posts: &[Post],
    open: &mut bool,
    md_cache: &mut crate::board::BoardMdCache,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
    out_action: &mut Option<PinnedStripAction>,
) {
    egui::Frame::new()
        .fill(p.surface1)
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(24.0)),
                Sense::click(),
            );
            let hot = hdr_resp.hovered() || hdr_resp.has_focus();
            paint_hover(ui, p, hdr_resp.id, hdr_rect, control_radius(p, 5), hot);
            paint_focus_ring(ui, p, hdr_rect, &hdr_resp);
            paint_icon(
                ui,
                Icon::Pin,
                Pos2::new(hdr_rect.left() + 10.0, hdr_rect.center().y),
                12.0,
                p.status_text(p.accent_text(), p.surface1),
            );
            let left = hdr_rect.left() + 24.0;
            let title = ui_font(Weight::SemiBold, 12.0);
            let title = paint_truncated_text(
                ui.painter(),
                left,
                hdr_rect.center().y,
                (hdr_rect.width() - 64.0).max(0.0),
                "Pinned",
                title,
                p.foreground,
            );
            paint_cached_text(
                ui.painter(),
                Pos2::new(left + title + 6.0, hdr_rect.center().y),
                Align2::LEFT_CENTER,
                pinned_posts.len().to_string(),
                ui_font(Weight::Regular, 12.0),
                p.foreground_muted,
            );
            paint_icon(
                ui,
                if *open { Icon::ChevronDown } else { Icon::ChevronRight },
                Pos2::new(hdr_rect.right() - 10.0, hdr_rect.center().y),
                12.0,
                p.foreground_muted,
            );
            hdr_resp.widget_info(|| {
                let label = plural(pinned_posts.len(), "pinned post");
                egui::WidgetInfo::selected(egui::Role::Button, true, *open, label)
            });
            if hdr_resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                *open = !*open;
            }

            if *open {
                for post in pinned_posts.iter().take(MAX_VISIBLE_PINS) {
                    let row_h = ui_row(40.0);
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), row_h),
                        Sense::click(),
                    );
                    let row_hot = resp.hovered() || resp.has_focus() || pointer_in(ui, rect);
                    let fill = if row_hot { p.surface2 } else { p.surface0 };
                    ui.painter().rect(
                        rect,
                        control_radius(p, 6),
                        fill,
                        Stroke::new(1.0, p.border),
                        StrokeKind::Inside,
                    );
                    paint_focus_ring(ui, p, rect, &resp);

                    // Unpin button on right
                    let unpin_size = ui_row(24.0);
                    let unpin_rect = Rect::from_center_size(
                        Pos2::new(rect.right() - unpin_size * 0.5 - 6.0, rect.center().y),
                        Vec2::splat(unpin_size),
                    );
                    let mut unpin_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(unpin_rect)
                            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
                    );
                    let unpin_clicked = IconButton::new(Icon::PinOff, "Unpin topic")
                        .small()
                        .show(&mut unpin_ui, p)
                        .clicked();

                    let av_rect = Rect::from_center_size(
                        Pos2::new(rect.left() + 16.0, rect.center().y),
                        Vec2::splat(18.0),
                    );
                    paint_member_avatar(
                        ui,
                        p,
                        av_rect,
                        post.agent_id.as_deref(),
                        owner_avatar,
                        owner_rev,
                        4.0,
                    );

                    let text_left = av_rect.right() + 7.0;
                    let text_w = (unpin_rect.left() - text_left - 6.0).max(40.0);
                    let meta = format!("{} · #{}", post.author, post.display_number());
                    paint_truncated_text(
                        ui.painter(),
                        text_left,
                        rect.top() + ui_row(11.0),
                        text_w,
                        &meta,
                        ui_font(Weight::SemiBold, 11.0),
                        p.foreground_muted,
                    );

                    let (_, body) = post.split_address_and_body();
                    let doc = md_cache.get_or_insert(post.id, body);
                    let spans = doc.preview_spans(120);
                    let mut job = if spans.is_empty() {
                        LayoutJob::simple(
                            body.lines().next().unwrap_or("").to_owned(),
                            ui_font(Weight::Regular, 11.5),
                            p.foreground,
                            text_w,
                        )
                    } else {
                        preview_job(&spans, 11.5, p.foreground)
                    };
                    job.wrap.max_width = text_w;
                    job.wrap.max_rows = 1;
                    let galley = elided_galley(ui.painter(), job);
                    let preview_y = row_galley_top(ui.painter(), rect.top() + ui_row(28.0), &galley);
                    ui.painter()
                        .galley(Pos2::new(text_left, preview_y), galley, p.foreground);

                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("Pinned post #{} by {}: {}", post.display_number(), post.author, post.text),
                        )
                    });
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if unpin_clicked {
                        *out_action = Some(PinnedStripAction::Unpin(post.id));
                    } else if resp.clicked() {
                        *out_action = Some(PinnedStripAction::Jump(post.id));
                    }
                    context_menu(&resp, |ui| {
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                icon: Some(Icon::ArrowDown),
                                label: "Jump to post",
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            *out_action = Some(PinnedStripAction::Jump(post.id));
                            ui.close();
                        }
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                icon: Some(Icon::MessageSquare),
                                label: "Open thread",
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            *out_action = Some(PinnedStripAction::Open(post.id));
                            ui.close();
                        }
                        menu_separator(ui, p);
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                icon: Some(Icon::PinOff),
                                label: "Unpin topic",
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            *out_action = Some(PinnedStripAction::Unpin(post.id));
                            ui.close();
                        }
                    });
                }
                if pinned_posts.len() > MAX_VISIBLE_PINS {
                    ui.label(muted(
                        p,
                        format!(
                            "Showing {MAX_VISIBLE_PINS} of {}",
                            plural(pinned_posts.len(), "pinned post")
                        ),
                    ));
                }
            }
        });
}

/// Renders leading notified `@addresses` (highlighted) followed by the post's Markdown body.
fn render_post_markdown(
    ui: &mut Ui,
    p: &Palette,
    md_cache: &mut crate::board::BoardMdCache,
    post: &Post,
    cwd: Option<&str>,
    attachment_root: Option<&str>,
) {
    let (address, body) = post.split_address_and_body();
    if !address.is_empty() {
        ui.label(
            RichText::new(address)
                .font(ui_font(Weight::Medium, 14.0))
                .color(p.accent_text()),
        );
    }
    let body = post.rich_body.as_deref().map_or(body, |(text, _)| text.trim());
    if !body.is_empty() {
        let doc = md_cache.get_or_insert(post.id, body);
        let style = MdStyle {
            font_size: 15.0,
            code_font_size: 13.5,
            muted: false,
        };
        ui.scope(|ui| doc.render(ui, p, style, cwd));
    }
    if let Some((_, extras)) = post.rich_body.as_deref() {
        ui.add_space(4.0);
        render_extras(ui, p, extras, attachment_root);
    }
}

fn post_link(workspace: &str, post: &Post) -> String {
    Reference::Board { workspace: workspace.to_owned(), post: Some(post.id) }
        .markdown(&format!("Post #{}", post.display_number()))
}

fn copy_post_link(ui: &mut Ui, p: &Palette, workspace: &str, post: &Post) {
    if IconButton::new(Icon::Link, "Copy post link").small().show(ui, p).clicked() {
        crate::clipboard::write_clipboard_text(ui.ctx(), &post_link(workspace, post));
    }
}

/// Fast O(1) height estimate for off-screen posts so virtualization never parses hidden Markdown.
fn estimate_post_body_height(post: &Post, width: f32, expanded: bool) -> f32 {
    let chars_per_line = (width / ui_row(8.0)).max(16.0);
    let mut lines: f32 = 0.0;
    for line in post.text.lines() {
        lines += (line.chars().count() as f32 / chars_per_line).ceil().max(1.0);
    }
    let est = (lines.max(1.0) * ui_row(22.0)).max(ui_row(20.0));
    if expanded {
        est
    } else {
        est.min(ui_row(COLLAPSED_POST_MAX_H) + ui_row(CONTROL_HEIGHT) + ui_row(2.0))
    }
}

#[allow(clippy::too_many_arguments)]
fn composer(
    ui: &mut Ui,
    p: &Palette,
    id_key: &str,
    placeholder: &str,
    button_label: &str,
    draft: &mut Draft,
    attachment_root: Option<&str>,
    picker: &ReferencePicker<'_>,
) -> (bool, egui::Id) {
    draft.receive_attachments();
    let mut post = false;
    let pending = draft.pending.is_some();
    ui.spacing_mut().item_spacing = Vec2::splat(6.0);
    if let Some(reason) = &draft.error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, reason);
    }
    ui.add_enabled_ui(!pending, |ui| {
        if !draft.attachments.is_empty() {
            egui::ScrollArea::vertical().id_salt(("board draft attachments", id_key))
                .max_height(ui_row(100.0)).auto_shrink([false, true]).show(ui, |ui| {
                    let mut remove = None;
                    for (index, file) in draft.attachments.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal(|ui| {
                                let chip_w = (ui.available_width()
                                    - ui_row(CONTROL_HEIGHT)
                                    - ui.spacing().item_spacing.x)
                                    .max(40.0);
                                ui.scope(|ui| {
                                    ui.set_max_width(chip_w);
                                    attachment_chip(ui, p, file, attachment_root);
                                });
                                let label = format!("Remove {}", file.name);
                                if IconButton::new(Icon::X, &label).show(ui, p).clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                    }
                    if let Some(index) = remove {
                        draft.attachments.remove(index);
                    }
                });
        }
        ui.horizontal(|ui| {
            let attach = TextButton::new(ButtonKind::Secondary, "Attach")
                .icon(Icon::Plus)
                .enabled(attachment_root.is_some() && crate::file_dialog::SUPPORTED && draft.staging.is_none())
                .show(ui, p);
            let hint = if attachment_root.is_some() {
                "Drop files or paste an image into the message field"
            } else {
                "Attachments require a local workspace folder"
            };
            if tooltip(attach.on_disabled_hover_text(hint), p, hint, None).clicked()
                && let Some(cwd) = attachment_root
            {
                draft.stage(ui.ctx(), cwd.to_owned(), || match crate::file_dialog::pick_board_files() {
                    Ok(paths) => paths.into_iter().map(|path| Ok(board::AttachmentSource::Path(path))).collect(),
                    Err(error) => vec![Err(error)],
                });
            }
            picker.show(ui, p, &mut draft.text);
            if draft.staging.is_some() {
                ui.label(muted(p, "Preparing attachments"));
            }
        });
    });
    let length = draft.length();
    if length > LONGEST_POST - 500 {
        let over = length > LONGEST_POST;
        let color = if over {
            p.status_text(p.status_danger, active_diff_surface(ui, p))
        } else {
            p.foreground_muted
        };
        let what = if over { "Too long" } else { "Length" };
        ui.label(
            RichText::new(format!("{what}: {length} of {LONGEST_POST} characters"))
                .font(ui_font(Weight::Regular, 12.0))
                .color(color),
        );
    }
    let can_post = !pending && draft.staging.is_none();
    let id = ui.scope_id().with(("board-message", id_key));
    ui.add_enabled_ui(!pending, |ui| {
        // Enter posts, Shift+Enter starts a new line.
        let enter = ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|i| take_enter(&mut i.events, |m| !m.shift));
        ui.horizontal_top(|ui| {
            let button = TextButton::new(ButtonKind::Primary, button_label);
            let button = if pending { button.busy() } else { button };
            let width = (ui.available_width() - ui.spacing().item_spacing.x - button.width(ui)).max(60.0);
            let field = ui.vertical(|ui| {
                growing_field_with_id(ui, p, id, &mut draft.text, placeholder, width)
            });
            name_field(&field.inner, placeholder);
            let ready = can_post && (1..=LONGEST_POST).contains(&draft.length());
            post = ui
                .add_enabled_ui(ready, |ui| button.show(ui, p).clicked())
                .inner;
        });
        post |= enter && can_post && (1..=LONGEST_POST).contains(&draft.length());
    });
    (post, id)
}

fn member_name_from<'a>(members: &'a [Member], id: &'a str) -> &'a str {
    members
        .iter()
        .find(|m| m.id == id)
        .map_or(id, |m| m.name.as_str())
}

fn open_target_for_member(
    agents: &std::collections::HashMap<String, state::AgentEntry>,
    member: &Member,
) -> Option<OpenTarget> {
    if agents.contains_key(&member.id) {
        return Some(OpenTarget::Agent(member.id.clone()));
    }
    if let (Some(coord), Some(sub)) = (&member.coordinator_agent_id, &member.swarm_conversation_id)
        && agents.contains_key(coord)
    {
        return Some(OpenTarget::SwarmWorker {
            parent_id: coord.clone(),
            subagent_id: sub.clone(),
        });
    }
    None
}

fn open_target_for_post(
    agents: &std::collections::HashMap<String, state::AgentEntry>,
    members: &[Member],
    post: &Post,
) -> Option<OpenTarget> {
    let agent_id = post.agent_id.as_deref()?;
    if agents.contains_key(agent_id) {
        return Some(OpenTarget::Agent(agent_id.to_owned()));
    }
    let member = members.iter().find(|m| m.id == agent_id)?;
    open_target_for_member(agents, member)
}

fn day_label(day: jiff::civil::Date, today: jiff::civil::Date) -> String {
    if day == today {
        "Today".to_owned()
    } else if today.yesterday().is_ok_and(|yesterday| day == yesterday) {
        "Yesterday".to_owned()
    } else if day.year() == today.year() {
        day.strftime("%A, %-d %B").to_string()
    } else {
        day.strftime("%-d %B %Y").to_string()
    }
}

/// Whom a post notified, such as "Parser, Tests and 3 more".
fn recipients_from(members: &[Member], post: &Post) -> String {
    let first: Vec<_> = post
        .recipients
        .iter()
        .take(2)
        .map(|id| member_name_from(members, id))
        .collect();
    match post.recipients.len() - first.len() {
        0 => first.join(", "),
        more => format!("{} and {more} more", first.join(", ")),
    }
}

/// What is in the list, from top to bottom.
enum Row {
    /// Older posts were deleted.
    Start(u64),
    Day(jiff::civil::Date),
    New,
    Post { index: usize, is_first: bool },
}

/// The posts, grouped by day and author. Returns an action if the user interacted with a post.
#[allow(clippy::too_many_arguments)]
fn post_list(
    ui: &mut Ui,
    p: &Palette,
    board: &mut Board,
    workspace: &str,
    today: jiff::civil::Date,
    agents: &std::collections::HashMap<String, state::AgentEntry>,
    workspace_cwd: Option<&str>,
    attachment_root: Option<&str>,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
) -> Option<PostAction> {
    if board.feed.is_none() {
        return None;
    }
    let is_searching = !board.query.trim().is_empty();
    let bar = if board.scrolls { crate::win2k::scroll_bar_room() } else { 0.0 };
    let full = ui.available_width() - bar;
    let width = (full - TEXT_LEFT - MARGIN - 4.0).max(40.0);
    let (ppp_bits, atlas_generation) = frame_render_metrics(ui.ctx());
    let scale_key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = crate::ui::widgets::FxHasher::default();
        ui_px(13.0).to_bits().hash(&mut h);
        ui_row(100.0).to_bits().hash(&mut h);
        atlas_generation.hash(&mut h);
        let v = h.finish();
        (v as u32) ^ ((v >> 32) as u32)
    };
    let key = [
        width.to_bits(),
        scale_key,
        ppp_bits,
        u32::from(p.dark) | (u32::from(p.has_classic_font()) << 1),
    ];
    if board.heights.0 != key {
        board.heights = (key, Default::default());
    } else if board.heights.1.len() > KEPT_POSTS * 4 {
        let feed = board.feed.as_ref().unwrap();
        let live: std::collections::HashSet<u64> = feed.posts.iter().map(|p| p.id).collect();
        board.heights.1.retain(|(id, _), _| live.contains(id));
    }
    let label_h = ui_row(30.0);
    let head_h = ui_row(22.0);
    let thread_bar_h = ui_row(26.0);

    let mut rows: Vec<(f32, f32, Row)> = Vec::with_capacity(board.matches.len() + 8);
    let mut y = 0.0;
    let mut jump_target_y: Option<f32> = None;
    let jump_post_id = board.jump_to_post.take();
    let oldest_kept = board.oldest_kept();

    {
        let feed = board.feed.as_ref().unwrap();
        let mut push = |height: f32, row: Row| -> f32 {
            let start = y;
            rows.push((start, height, row));
            y += height;
            start
        };
        if let Some(oldest) = oldest_kept.filter(|_| !is_searching) {
            push(label_h, Row::Start(oldest));
        }
        let mut before: Option<&Post> = None;
        let mut news = 0;
        for &index in &board.matches {
            let post = &feed.posts[index];
            let day = post.at.map(|(_, day)| day);
            if let Some(day) = day
                && before.is_none_or(|prev| prev.at.is_none_or(|(_, last)| last != day))
            {
                push(label_h, Row::Day(day));
                before = None;
            }
            if board.read.is_some_and(|read| post.id > read) {
                if news == 0 && !is_searching {
                    push(label_h, Row::New);
                    before = None;
                }
                news += 1;
            }
            let is_first = !before.is_some_and(|prev| post.continues(prev));
            let expanded = board.expanded.contains(&post.id);
            let body_h = board
                .heights
                .1
                .get(&(post.id, expanded))
                .copied()
                .unwrap_or_else(|| estimate_post_body_height(post, width, expanded));
            let has_replies = board.reply_count(post.id) > 0;
            let height = if is_first { head_h + ui_row(8.0) } else { 0.0 }
                + body_h
                + if has_replies { thread_bar_h } else { 0.0 }
                + ui_row(14.0);
            let row_y = push(height, Row::Post { index, is_first });
            if jump_post_id == Some(post.id) {
                jump_target_y = Some(row_y);
            }
            before = Some(post);
        }
    }

    let bottom = ui_row(8.0);
    let total = y + bottom;

    let mut action: Option<PostAction> = None;
    let mut height_changed = false;
    let jumps = std::mem::take(&mut board.jump);
    board.follow |= jumps;
    let mut area = scroll().stick_to_bottom(board.follow && jump_target_y.is_none());
    if let Some(target_y) = jump_target_y {
        area = area.vertical_scroll_offset(target_y);
    } else if jumps {
        area = area.vertical_scroll_offset(total);
    }

    let output = tab_scroll(ui, &format!("board/posts/{workspace}"), area, |ui, area| {
        area.show_viewport(ui, |ui, view| {
            let (canvas, _) = ui.allocate_exact_size(Vec2::new(full, total), Sense::hover());
            let first = rows.partition_point(|(top, height, _)| top + height < view.top());
            for (top, height, row) in &rows[first..] {
                if *top > view.bottom() {
                    break;
                }
                let rect = Rect::from_min_size(
                    canvas.min + Vec2::new(0.0, *top),
                    Vec2::new(full, *height),
                );
                match row {
                    Row::Start(oldest) => {
                        let text = format!(
                            "The board keeps the last {KEPT_POSTS} posts. Posts before #{oldest} are deleted."
                        );
                        divider(ui, p, rect, &text, p.foreground_extra_muted, false, false);
                    }
                    Row::Day(day) => {
                        divider(ui, p, rect, &day_label(*day, today), p.foreground_muted, true, false)
                    }
                    Row::New => {
                        let accent = p.status_text(p.accent_text(), active_diff_surface(ui, p));
                        divider(ui, p, rect, "New", accent, true, true)
                    }
                    Row::Post { index, is_first } => {
                        let feed = board.feed.as_ref().unwrap();
                        let post = &feed.posts[*index];
                        let post_id = post.id;
                        let is_pinned = board.is_pinned(post_id);
                        let expanded = board.expanded.contains(&post_id);
                        let reply_count = board.reply_count(post_id);
                        if let Some(root) = attachment_root
                            && (reply_count > 0 || (!expanded && post.rich_body.is_some()))
                            && ui.rect_contains_pointer(rect)
                        {
                            let key = ui.scope_id().with((
                                "board thumbnail",
                                workspace,
                                root,
                                post_id,
                                board.feed_revision,
                                ui.pixels_per_point().to_bits(),
                            ));
                            crate::prefetch::on_hover(ui, key, rect, || {
                                content::prefetch_thread(ui, root, post, board.replies(post_id));
                                true
                            });
                        }
                        let participants = if reply_count > 0 {
                            board.thread_participants(post_id, 4)
                        } else {
                            Vec::new()
                        };
                        let (measured_h, row_action) = post_row(
                            ui,
                            p,
                            &feed.members,
                            post,
                            rect,
                            *is_first,
                            width,
                            is_pinned,
                            expanded,
                            reply_count,
                            &participants,
                            agents,
                            workspace_cwd,
                            attachment_root,
                            workspace,
                            owner_avatar,
                            owner_rev,
                            &mut board.md_cache,
                        );
                        let prev_h = board.heights.1.insert((post_id, expanded), measured_h);
                        if prev_h.is_none_or(|old| (old - measured_h).abs() > 1.0) {
                            height_changed = true;
                        }
                        if row_action.is_some() {
                            action = row_action;
                        }
                    }
                }
            }
        })
    });

    let scrolls = output.content_size.y > output.inner_rect.height();
    if height_changed || std::mem::replace(&mut board.scrolls, scrolls) != scrolls {
        ui.ctx().request_repaint();
    }

    let hidden =
        output.content_size.y - output.state.clamped_offset().y - output.inner_rect.height();
    board.follow = hidden <= 1.0 && jump_target_y.is_none();
    if hidden > ui_row(24.0) {
        let last_seen = output.state.clamped_offset().y + output.inner_rect.height();
        let feed = board.feed.as_ref().unwrap();
        let below = rows.iter().filter(|(top, _, row)| {
            *top >= last_seen
                && matches!(row, Row::Post { index, .. } if feed.posts[*index].id > board.seen)
        });
        let label = match below.count() {
            0 => "Latest".to_owned(),
            1 => "1 new post".to_owned(),
            count => format!("{count} new posts"),
        };
        let place = Rect::from_center_size(
            output.inner_rect.center_bottom() - Vec2::new(0.0, ui_row(24.0)),
            Vec2::new(ui_row(140.0).min(output.inner_rect.width()), ui_row(CONTROL_HEIGHT)),
        );
        let layout = Layout::top_down(Align::Center);
        let mut over = ui.new_child(egui::UiBuilder::new().max_rect(place).layout(layout));
        let back = over.painter().add(egui::Shape::Noop);
        let button = TextButton::new(ButtonKind::Secondary, &label)
            .icon(Icon::ArrowDown)
            .show(&mut over, p);
        over.painter()
            .set(back, egui::Shape::rect_filled(button.rect, control_radius(p, 6), p.surface1));
        if button.clicked() {
            action = None;
            board.jump = true;
            over.ctx().request_repaint();
        }
    }
    action
}

fn divider(ui: &Ui, p: &Palette, rect: Rect, text: &str, color: Color32, has_rule: bool, accent_rule: bool) {
    let font = ui_font(Weight::Medium, 11.5);
    let room = rect.width() - 2.0 * MARGIN;
    let galley = elided_galley(ui.painter(), {
        let mut job = LayoutJob::simple(text.to_owned(), font, color, room);
        job.wrap.max_rows = 1;
        job
    });
    let size = galley.size();
    let y = rect.center().y;
    if has_rule {
        let stroke = egui::Stroke::new(
            1.0,
            if accent_rule {
                color.gamma_multiply(0.5)
            } else {
                p.border
            },
        );
        let half = size.x * 0.5 + 10.0;
        ui.painter()
            .hline(rect.left() + MARGIN..=rect.center().x - half, y, stroke);
        ui.painter()
            .hline(rect.center().x + half..=rect.right() - MARGIN, y, stroke);
    }
    ui.painter().galley(rect.center() - size * 0.5, galley, color);
    let label = ui.interact(rect, ui.scope_id().with(("board_divider", text)), Sense::hover());
    label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// Paints a single post row with JRPG avatar, rendered Markdown, hover actions, context menu,
/// and thread summary bar. Returns `(measured_body_height, optional_action)`.
#[allow(clippy::too_many_arguments)]
fn post_row(
    ui: &mut Ui,
    p: &Palette,
    members: &[Member],
    post: &Post,
    rect: Rect,
    is_first: bool,
    width: f32,
    is_pinned: bool,
    expanded: bool,
    reply_count: usize,
    participants: &[(Option<String>, String)],
    agents: &std::collections::HashMap<String, state::AgentEntry>,
    workspace_cwd: Option<&str>,
    attachment_root: Option<&str>,
    workspace: &str,
    owner_avatar: &OwnerAvatarConfig,
    owner_rev: u64,
    md_cache: &mut crate::board::BoardMdCache,
) -> (f32, Option<PostAction>) {
    let mut action: Option<PostAction> = None;
    let resp = ui.interact(rect, ui.scope_id().with(("board_post", post.id)), Sense::click());
    crate::render_cache::record_widget(&resp);
    let pointer_in = ui.rect_contains_pointer(rect);
    let is_hot = resp.hovered() || resp.has_focus() || pointer_in;
    let row_bg_rect = rect.shrink2(Vec2::new(2.0, 0.0));
    paint_hover(ui, p, resp.id, row_bg_rect, control_radius(p, 6), is_hot);
    paint_focus_ring(ui, p, row_bg_rect, &resp);

    let left = rect.left() + TEXT_LEFT;
    let mut top = rect.top() + ui_row(4.0);
    let time = post.clock.clone();
    let actions_w = ui_row(POST_ACTIONS);
    let actions_h = ui_row(24.0);

    if is_first {
        top += ui_row(4.0);
        let cy = top + ui_row(9.0);
        let av_rect = Rect::from_center_size(
            Pos2::new(rect.left() + MARGIN + AVATAR_SIZE * 0.5, cy + 3.0),
            Vec2::splat(AVATAR_SIZE),
        );
        paint_member_avatar(
            ui,
            p,
            av_rect,
            post.agent_id.as_deref(),
            owner_avatar,
            owner_rev,
            6.0,
        );
        if post.agent_id.is_none() {
            let av_resp = ui.interact(
                av_rect,
                ui.scope_id().with(("board_owner_avatar", post.id)),
                Sense::click(),
            );
            if av_resp.hovered() {
                ui.painter().rect_stroke(
                    av_rect.expand(1.5),
                    control_radius(p, 6),
                    Stroke::new(1.5, p.accent_text()),
                    StrokeKind::Outside,
                );
            }
            paint_focus_ring(ui, p, av_rect.expand(1.5), &av_resp);
            av_resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Change your avatar")
            });
            if tooltip(av_resp, p, "Change your avatar", None)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                action = Some(PostAction::OpenOwnerAvatarPicker);
            }
        }

        let small = ui_font(Weight::Regular, 11.5);
        let stamp_right = if is_hot {
            rect.right() - MARGIN - actions_w - 6.0
        } else {
            left + width
        };
        let stamp = Pos2::new(stamp_right, cy);
        let stamp = paint_cached_text(
            ui.painter(),
            stamp,
            Align2::RIGHT_CENTER,
            &time,
            small.clone(),
            p.foreground_muted,
        );
        let mut room = (stamp.left() - left - 8.0).max(20.0);
        if is_pinned {
            paint_icon(
                ui,
                Icon::Pin,
                Pos2::new(stamp.left() - 10.0, cy),
                12.0,
                p.status_text(p.accent_text(), active_diff_surface(ui, p)),
            );
            room = (room - 16.0).max(20.0);
        }
        let to = (!post.recipients.is_empty())
            .then(|| format!("to {}", recipients_from(members, post)));
        let name_room = if to.is_some() { room * 0.6 } else { room };
        let name_w = paint_truncated_text(
            ui.painter(),
            left,
            cy,
            name_room,
            &post.author,
            ui_font(Weight::SemiBold, 14.0),
            p.foreground,
        );
        if let Some(to) = to {
            let at = left + name_w + 6.0;
            paint_truncated_text(
                ui.painter(),
                at,
                cy,
                (room - name_w - 6.0).max(0.0),
                &to,
                small,
                p.foreground_muted,
            );
        }
        top += ui_row(22.0);
    } else if is_hot {
        let at = Pos2::new(rect.left() + MARGIN + AVATAR_SIZE * 0.5, top + ui_row(8.0));
        paint_cached_text(
            ui.painter(),
            at,
            Align2::CENTER_CENTER,
            &time,
            ui_font(Weight::Regular, 9.5),
            p.foreground_extra_muted,
        );
    }

    // Render Markdown body with optional smooth collapse for very long posts.
    let max_body_h = ui_row(COLLAPSED_POST_MAX_H);
    let body_rect = Rect::from_min_size(
        Pos2::new(left, top),
        Vec2::new(width, if expanded { 10_000.0 } else { max_body_h }),
    );
    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    if !expanded {
        let clip = body_ui.clip_rect().intersect(Rect::from_min_size(
            Pos2::new(left - 2.0, top),
            Vec2::new(width + 4.0, max_body_h),
        ));
        body_ui.set_clip_rect(clip);
    }
    let before_y = body_ui.cursor().top();
    render_post_markdown(&mut body_ui, p, md_cache, post, workspace_cwd, attachment_root);
    let over_md_link = ui
        .ctx()
        .output(|o| o.cursor_icon == egui::CursorIcon::PointingHand);
    let natural_h = (body_ui.cursor().top() - before_y).max(ui_row(18.0));
    let is_long = natural_h > max_body_h + 2.0;
    let shown_body_h = if expanded || !is_long {
        natural_h
    } else {
        max_body_h
    };
    let mut measured_body_h = shown_body_h;

    if is_long {
        if !expanded && p.glass.is_none() && !p.eink && !p.high_contrast {
            let base = active_diff_surface(ui, p);
            let fade_color = if is_hot { base.blend(hover_fill(p)) } else { base };
            let fade_h = ui_row(22.0).min(shown_body_h * 0.4);
            let fade_rect = Rect::from_min_max(
                Pos2::new(left, top + shown_body_h - fade_h),
                Pos2::new(left + width, top + shown_body_h),
            );
            ui.painter().add(egui::Shape::gradient_rect(
                fade_rect,
                egui::Direction::TopDown,
                [Color32::TRANSPARENT, fade_color],
            ));
        }
        let toggle_h = ui_row(CONTROL_HEIGHT);
        let toggle_top = top + shown_body_h + ui_row(2.0);
        let toggle_label = if expanded { "Show less" } else { "Show more" };
        let toggle_rect = Rect::from_min_size(
            Pos2::new(left, toggle_top),
            Vec2::new(width.min(ui_row(110.0)), toggle_h),
        );
        let mut toggle_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(toggle_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if TextButton::new(ButtonKind::Ghost, toggle_label)
            .show(&mut toggle_ui, p)
            .clicked()
        {
            action = Some(PostAction::ToggleExpand(post.id));
        }
        measured_body_h += toggle_h + ui_row(2.0);
    }

    // Hover quick actions (Pin/Unpin + Reply in thread) in top-right of post row, over the text of a
    // post without a header.
    if is_hot {
        let actions_rect = Rect::from_min_size(
            Pos2::new(rect.right() - MARGIN - actions_w, rect.top() + ui_row(4.0) + 1.0),
            Vec2::new(actions_w, actions_h),
        );
        if !is_first {
            let under = active_diff_surface(ui, p).blend(hover_fill(p));
            ui.painter().rect_filled(
                actions_rect.expand2(Vec2::new(4.0, 0.0)),
                control_radius(p, 5),
                under,
            );
        }
        let mut act_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(actions_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        act_ui.spacing_mut().item_spacing.x = 2.0;
        let pin_icon = if is_pinned { Icon::PinOff } else { Icon::Pin };
        let pin_tip = if is_pinned { "Unpin topic" } else { "Pin topic" };
        if IconButton::new(pin_icon, pin_tip).small().show(&mut act_ui, p).clicked() {
            action = Some(PostAction::TogglePin(post.id));
        }
        if IconButton::new(Icon::MessageSquare, "Reply in thread")
            .small()
            .show(&mut act_ui, p)
            .clicked()
        {
            action = Some(PostAction::OpenThread(post.id));
        }
    }

    // Thread reply summary bar (participant JRPG mini-avatars + reply count).
    if reply_count > 0 {
        let bar_top = top + measured_body_h + ui_row(4.0);
        let bar_rect = Rect::from_min_size(
            Pos2::new(left, bar_top),
            Vec2::new(width.min(ui_row(240.0)), ui_row(22.0)),
        );
        let bar_resp = ui.interact(
            bar_rect,
            ui.scope_id().with(("board_thread_bar", post.id)),
            Sense::click(),
        );
        let bar_hot = bar_resp.hovered() || bar_resp.has_focus();
        paint_hover(ui, p, bar_resp.id, bar_rect, control_radius(p, 5), bar_hot);
        paint_focus_ring(ui, p, bar_rect, &bar_resp);

        let mut x = bar_rect.left() + 4.0;
        for (part_agent, _) in participants {
            let mini_rect = Rect::from_center_size(
                Pos2::new(x + MINI_AVATAR_SIZE * 0.5, bar_rect.center().y),
                Vec2::splat(MINI_AVATAR_SIZE),
            );
            paint_member_avatar(
                ui,
                p,
                mini_rect,
                part_agent.as_deref(),
                owner_avatar,
                owner_rev,
                4.0,
            );
            x += MINI_AVATAR_SIZE - 3.0;
        }
        if !participants.is_empty() {
            x += 8.0;
        } else {
            x += 2.0;
        }
        let reply_label = plural(reply_count, "reply");
        paint_truncated_text(
            ui.painter(),
            x,
            bar_rect.center().y,
            (bar_rect.right() - x - 6.0).max(20.0),
            &reply_label,
            ui_font(Weight::Medium, 11.5),
            p.status_text(p.accent_text(), active_diff_surface(ui, p)),
        );
        bar_resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Open thread for post {} ({reply_label})", post.display_number()),
            )
        });
        if bar_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            action = Some(PostAction::OpenThread(post.id));
        }
    }

    // Right-click context menu on post row.
    context_menu(&resp, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::MessageSquare),
                label: "Reply in thread",
                ..Default::default()
            },
        )
        .clicked()
        {
            action = Some(PostAction::OpenThread(post.id));
            ui.close();
        }
        let pin_row = if is_pinned {
            MenuRow {
                icon: Some(Icon::PinOff),
                label: "Unpin topic",
                ..Default::default()
            }
        } else {
            MenuRow {
                icon: Some(Icon::Pin),
                label: "Pin topic",
                ..Default::default()
            }
        };
        if menu_row(ui, p, pin_row).clicked() {
            action = Some(PostAction::TogglePin(post.id));
            ui.close();
        }
        if post.agent_id.is_none()
            && menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::Sparkles),
                    label: "Change your avatar",
                    ..Default::default()
                },
            )
            .clicked()
        {
            action = Some(PostAction::OpenOwnerAvatarPicker);
            ui.close();
        }
        menu_separator(ui, p);
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy post",
                ..Default::default()
            },
        )
        .clicked()
        {
            crate::clipboard::write_clipboard_text(ui.ctx(), &post.text);
            ui.close();
        }
        if menu_row(ui, p, MenuRow {
            icon: Some(Icon::Link),
            label: "Copy post link",
            ..Default::default()
        }).clicked() {
            crate::clipboard::write_clipboard_text(ui.ctx(), &post_link(workspace, post));
            ui.close();
        }
        if let Some(target) = open_target_for_post(agents, members, post)
            && menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(Icon::ExternalLink),
                    label: "Open conversation",
                    ..Default::default()
                },
            )
            .clicked()
        {
            action = Some(PostAction::OpenTarget(target));
            ui.close();
        }
    });

    resp.widget_info(|| {
        let to = if post.recipients.is_empty() {
            String::new()
        } else {
            format!(" to {}", recipients_from(members, post))
        };
        let label = format!(
            "Open post {} by {}{to}, {time}. {}",
            post.display_number(),
            post.author,
            post.text
        );
        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
    });
    let click_pos = ui.input(|i| {
        if i.pointer.primary_clicked() {
            i.pointer.interact_pos()
        } else {
            None
        }
    });
    let body_clicked = !over_md_link
        && !egui::Popup::is_any_open(ui.ctx())
        && click_pos.is_some_and(|pos| {
            body_rect.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
        });
    if action.is_none()
        && (resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() || body_clicked)
    {
        action = Some(PostAction::OpenThread(post.id));
    }

    (measured_body_h, action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ExplorerTab;
    use crate::ui::explorer::show_right_explorer;
    use serde_json::json;

    #[test]
    fn board_shows_workspace_posts_and_filters_by_author() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts_of(false));
        let mut state = AppState::new(
            String::new(),
            None,
            crate::theme::ThemeKind::PaseoDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.selected_workspace_id = Some("w".into());
        state.show_right_explorer = true;
        state.right_explorer_width = 440.0;
        state.explorer.active_tab = ExplorerTab::Board;
        let render = |state: &mut AppState| {
            let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 560.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .filter_map(|s| match s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        state.connection = ConnectionState::Connected(Default::default());
        assert!(
            render(&mut state)
                .iter()
                .any(|s| s.contains("Update the daemon"))
        );
        assert!(state.board.workspace.is_none());
        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({"features":{"pluginSubscriptions":true}})).unwrap(),
        );
        assert!(render(&mut state).iter().any(|s| s.contains("Install and enable the workspace-board plugin")));
        assert!(state.board.workspace.is_none());
        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({"features":{"workspaceBoard":true}})).unwrap(),
        );
        state.sync_board(true);
        assert!(render(&mut state).iter().any(|s| s == "Loading board"));
        let connected = std::mem::replace(&mut state.connection, ConnectionState::Disconnected("gone".into()));
        assert!(render(&mut state).iter().any(|s| s == "Not connected"));
        state.connection = connected;
        state.sync_board(true);
        state.board.feed = Some(
            serde_json::from_value(json!({
                "posts": [
                    {"id":1,"author":"Parser","text":"Ready for **review**"},
                    {"id":2,"author":"Tests","text":"Checking `coverage`"}
                ],
                "members":[{"id":"parser","name":"Parser","handle":"parser","status":"idle"}]
            }))
            .unwrap(),
        );
        state.board.filter();
        let texts = render(&mut state);
        for label in ["Board", "Disk", "Members", "Post"] {
            assert!(texts.iter().any(|s| s == label), "{texts:?}");
        }
        // Markdown syntax is rendered (no raw ** or backticks).
        assert!(texts.iter().any(|s| s.contains("Ready for review")), "{texts:?}");
        assert!(!texts.iter().any(|s| s.contains("**review**")), "{texts:?}");
        assert!(texts.iter().any(|s| s.contains("Checking coverage")), "{texts:?}");
        assert!(!texts.iter().any(|s| s.contains("`coverage`")), "{texts:?}");

        state.board.query = "parSER".into();
        state.board.filter();
        let texts = render(&mut state);
        assert!(texts.iter().any(|s| s.contains("Ready for review")));
        assert!(!texts.iter().any(|s| s.contains("Checking coverage")));
        state.board.members_open = true;
        assert!(render(&mut state).iter().any(|s| s.contains("@parser")));
    }

    struct Page {
        ctx: egui::Context,
        state: AppState,
        commands: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    }

    impl Page {
        fn new(posts: serde_json::Value) -> Self {
            let ctx = egui::Context::default();
            let mut state = crate::ui::tests::test_ctx_and_state().1;
            let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
            let (_, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
            state.selected_workspace_id = Some("w".into());
            state.show_right_explorer = true;
            state.right_explorer_width = 340.0;
            state.explorer.active_tab = ExplorerTab::Board;
            state.frame_now_secs = jiff::Timestamp::now().as_second();
            let info = serde_json::from_value(json!({
                "features": {
                    "workspaceBoard": true,
                    "workspaceBoardPins": true,
                    "workspaceBoardThreads": true
                }
            }))
            .unwrap();
            state.connection = ConnectionState::Connected(info);
            state.sync_board(true);
            let mut page = Self { ctx, state, commands };
            page.receive(
                posts,
                json!([{"id":"tests","name":"Tests","handle":"tests","status":"idle"}]),
            );
            page
        }

        fn submitted_post(&mut self) -> u64 {
            std::iter::from_fn(|| self.commands.try_recv().ok())
                .find_map(|command| match command {
                    UiCommand::PluginCall { plugin_id, method, call, .. }
                        if plugin_id == crate::board::PLUGIN && method == "post" => Some(call),
                    _ => None,
                })
                .expect("the Board sent a post command")
        }

        fn receive(&mut self, posts: serde_json::Value, members: serde_json::Value) {
            let feed = serde_json::from_value(json!({ "posts": posts, "members": members })).unwrap();
            let watch = self.state.board.watch();
            self.state.board.receive(watch, Ok(feed));
        }

        /// What the accessible parts say, and where they are.
        fn draw(&mut self, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
            let tree = self.draw_tree(events);
            let nodes = tree.nodes.iter().filter_map(|(_, node)| {
                let (label, at) = (node.label().or(node.value())?, node.bounds()?);
                Some((
                    label.to_owned(),
                    Pos2::new((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0),
                ))
            });
            nodes.collect()
        }

        fn draw_tree(&mut self, events: Vec<egui::Event>) -> egui::accesskit::TreeUpdate {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 560.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                focused: true,
                ..Default::default()
            };
            self.ctx.enable_accesskit();
            let state = &mut self.state;
            let mut out = self.ctx.run_ui(input, |ui| show_right_explorer(ui, state));
            let tree = out
                .platform_output
                .accesskit_update
                .take()
                .expect("an accessibility tree");
            out.drop_without_applying_deltas();
            tree
        }

        fn settle(&mut self) -> Vec<(String, Pos2)> {
            (0..4).for_each(|_| _ = self.draw(Vec::new()));
            self.draw(Vec::new())
        }

        fn has(&mut self, text: &str) -> bool {
            self.settle().iter().any(|(label, _)| label.contains(text))
        }

        fn click(&mut self, text: &str) {
            let nodes = self.settle();
            let exact = nodes.iter().find(|(label, _)| label == text);
            let pos = exact
                .or_else(|| nodes.iter().find(|(label, _)| label.contains(text)))
                .unwrap_or_else(|| panic!("no {text:?} in {nodes:?}"))
                .1;
            self.draw(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
                self.draw(vec![egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                }]);
            }
        }
    }

    fn post(id: u64, minutes_ago: i64, text: &str) -> serde_json::Value {
        let time = jiff::Timestamp::from_second(
            jiff::Timestamp::now().as_second() - minutes_ago * 60,
        )
        .unwrap();
        json!({ "id": id, "time": time.to_string(), "author": "Parser", "agentId": "parser", "recipients": [], "text": text })
    }

    #[test]
    fn escape_from_a_focused_board_reply_keeps_its_draft_and_focuses_search() {
        let mut page = Page::new(json!([post(1, 1, "Release notes")]));
        page.state.board.detail = Some(1);
        page.settle();
        let target = page.ctx.data(|data| data.get_temp::<ComposerTarget>(board::composer_target_key())).unwrap();
        page.ctx.memory_mut(|m| m.request_focus(target.field));
        page.draw(vec![egui::Event::Text("Draft reply".into())]);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 560.0))),
            events: crate::ui::tests::key_press(Key::Escape),
            ..Default::default()
        };
        page.ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            crate::ui::shortcuts::handle_shortcuts(&ctx, &mut page.state);
            show_right_explorer(ui, &mut page.state);
        }).drop_without_applying_deltas();
        assert!(page.state.board.detail.is_none());
        assert_eq!(page.state.board.thread_drafts[&("w".into(), 1)].text, "Draft reply");
        page.draw(vec![egui::Event::Text("Release".into())]);
        assert_eq!(page.state.board.query, "Release");
    }

    #[test]
    fn filtered_board_offers_to_restore_posts() {
        let mut page = Page::new(json!([post(1, 1, "Release notes")]));
        page.state.board.query = "absent".into();
        page.state.board.filter();
        assert!(page.has("No matching posts"));
        page.click("Clear filter");
        assert!(page.state.board.query.is_empty());
        assert!(page.has("Release notes"));
    }

    #[test]
    fn empty_board_action_focuses_the_post_composer() {
        let mut page = Page::new(json!([]));
        assert!(page.has("No posts yet"));
        page.click("Write a post");
        page.draw(vec![egui::Event::Text("First post".into())]);
        assert_eq!(page.state.board.drafts["w"].text, "First post");
    }

    #[test]
    fn many_long_posts_build_only_the_rows_in_view() {
        let text = "@tests A sentence that is long enough to need a second line in the pane. "
            .repeat(40);
        let mut posts: Vec<_> = (1..=250)
            .map(|id| post(id, 2 * (251 - id as i64), &text))
            .collect();
        posts[249]["recipients"] = json!(["tests"]);
        let mut page = Page::new(json!(posts));
        let shown = page
            .settle()
            .iter()
            .filter(|(label, _)| label.starts_with("Open post"))
            .count();
        assert!((1..12).contains(&shown), "{shown} rows");
        assert!(
            page.has("Open post 250 by Parser to Tests"),
            "the list starts at the newest post"
        );
        page.click("Open post 250");
        assert!(page.has("Copy post"));
    }

    #[test]
    fn posts_after_the_last_visit_are_marked_and_counted_while_scrolled_up() {
        let mut page = Page::new(json!(
            (1..=60)
                .map(|id: u64| post(id, 200 - id as i64, "Done."))
                .collect::<Vec<_>>()
        ));
        assert!(!page.has("New"), "nothing is new on the first visit");
        assert_eq!(page.state.board.seen, 60);
        let up = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        page.draw(vec![egui::Event::PointerMoved(Pos2::new(650.0, 300.0))]);
        page.draw(vec![up]);
        assert!(page.has("Latest"));
        assert!(!page.has("Open post 60 "));
        page.receive(
            json!([post(61, 0, "One more."), post(62, 0, "And another.")]),
            json!([]),
        );
        assert!(page.has("2 new posts"));
        assert_eq!(page.state.board.seen, 60);
        page.click("2 new posts");
        assert!(page.has("Open post 62 ") && !page.has("Latest"));
        assert!(
            page.state.board.read == Some(60),
            "the posts since the first visit stay marked"
        );
        assert_eq!(page.state.board.seen, 62);
    }

    #[test]
    fn rows_are_as_tall_as_their_text_at_every_width() {
        let long = "The names of the tokens changed. ".repeat(12);
        let mut page = Page::new(json!([post(1, 3, "Done"), post(2, 2, &long)]));
        page.settle();
        let narrow = page.state.board.heights.1.clone();
        assert!(narrow[&(2, false)] > narrow[&(1, false)] + 20.0, "{narrow:?}");
        page.ctx = egui::Context::default();
        page.state.right_explorer_width = 700.0;
        page.settle();
        assert!(page.state.board.heights.1[&(2, false)] < narrow[&(2, false)]);
    }

    #[test]
    fn a_sent_post_opens_the_list_at_the_newest_post() {
        let mut page = Page::new(json!(
            (1..=60)
                .map(|id: u64| post(id, 200 - id as i64, "Done."))
                .collect::<Vec<_>>()
        ));
        page.settle();
        page.state
            .board
            .drafts
            .entry("w".into())
            .or_default()
            .text = "Taking it.".into();
        page.state.board.detail = Some(3);
        // Back to main board to submit a root post.
        page.state.board.detail = None;
        page.click("Post");
        let call = page.submitted_post();
        assert_eq!(page.state.board.drafts["w"].pending, Some(call));
        assert!(page.state.board.detail.is_none());
        assert!(page.has("Open post 60 "));
        page.receive(json!([post(61, 0, "Taking it.")]), json!([]));
        page.state
            .board
            .answered(call, Ok(json!({ "post": { "id": 61 }, "failed": [] })));
        assert_eq!(page.state.board.read, Some(61), "an own post is not new");
    }

    #[test]
    fn deleted_posts_are_named_in_the_list_and_in_an_empty_search() {
        let mut page = Page::new(json!([post(41, 3, "Kept.")]));
        assert!(page.has("Posts before #41 are deleted"));
        page.state.board.query = "tokens".into();
        page.state.board.filter();
        assert!(page.has("cannot be searched"));
        let mut page = Page::new(json!([post(1, 3, "First.")]));
        assert!(!page.has("deleted"));
    }

    #[test]
    fn pinned_strip_threads_swarm_header_and_owner_avatar_picker_work() {
        let mut page = Page::new(json!([]));
        let watch = page.state.board.watch();
        let feed: Feed = serde_json::from_value(json!({
            "posts": [
                {
                    "id": 1000001,
                    "swarmSeq": 1,
                    "swarmId": "swarm-1",
                    "swarmThreadId": "t-ui",
                    "time": jiff::Timestamp::now().to_string(),
                    "author": "Coordinator",
                    "agentId": "coord",
                    "recipients": ["worker-1"],
                    "text": "@worker-1 Build **JRPG avatars** and `markdown`."
                },
                {
                    "id": 2,
                    "parentId": 1000001,
                    "time": jiff::Timestamp::now().to_string(),
                    "author": "Worker 1",
                    "agentId": "worker-1",
                    "recipients": [],
                    "text": "Avatars are ready!"
                }
            ],
            "members": [
                {"id": "coord", "name": "Coordinator", "handle": "coordinator", "status": "running", "role": "coordinator"},
                {"id": "worker-1", "name": "Worker 1", "handle": "worker-1", "status": "working", "role": "worker", "task": "Build avatars"}
            ],
            "pinnedIds": [1000001],
            "swarm": {
                "swarmId": "swarm-1",
                "coordinatorAgentId": "coord",
                "title": "Board Swarm",
                "goalTitle": "Ship Board Upgrades",
                "goalLine": "Avatars, markdown, pins, and threads.",
                "threads": [
                    {"id": "t-ui", "title": "Board UI", "tasks": ["worker-1"]}
                ]
            }
        }))
        .unwrap();
        page.state.board.receive(watch, Ok(feed));

        // Swarm header, pinned strip, and thread reply pill all render cleanly.
        assert!(page.has("1 pinned post"));
        assert!(page.has("Board UI"));
        assert!(page.has("Open thread for post 1 (1 reply)"));

        // Owner avatar picker opens, rerolls JRPG seed, and resets cleanly.
        page.click("Change your avatar");
        assert!(page.state.board.avatar_picker_open);
        page.click("New portrait");
        assert!(matches!(
            page.state.config.owner_avatar,
            OwnerAvatarConfig::Seed { .. }
        ));
        page.click("Reset");
        assert_eq!(page.state.config.owner_avatar, OwnerAvatarConfig::Default);
        page.click("Close avatar picker");
        assert!(!page.state.board.avatar_picker_open);

        // Opening thread view shows reply and switches composer to Reply.
        page.click("Open thread for post 1");
        assert_eq!(page.state.board.detail, Some(1000001));
        assert!(page.has("Reply"));
    }

    #[test]
    fn board_reference_chip_switches_to_sibling_and_resolves_reply_after_feed() {
        let target = Reference::Board { workspace: "sibling".into(), post: Some(3) };
        let mut page = Page::new(json!([post(1, 3, &target.markdown("Sibling post #3"))]));
        page.state.workspaces.insert("sibling".into(), crate::protocol::WorkspaceDescriptor {
            id: "sibling".into(),
            name: "Sibling".into(),
            ..Default::default()
        });
        page.click("Sibling post #3");
        assert_eq!(page.state.selected_workspace_id.as_deref(), Some("sibling"));
        assert_eq!(page.state.explorer.active_tab, ExplorerTab::Board);
        assert_eq!(page.state.board.reference_post, Some(3));
        let mut reply = post(3, 1, "Linked reply content.");
        reply["parentId"] = json!(2);
        page.receive(json!([post(2, 2, "Root"), reply]), json!([]));
        page.settle();
        assert_eq!(page.state.board.detail, Some(2));
        assert_eq!(page.state.board.highlighted_post, Some(3));
    }

    #[test]
    fn the_link_menu_has_rows_of_one_width_and_adds_what_is_picked() {
        let mut page = Page::new(json!([post(1, 3, "The parser is done.")]));
        for (id, name) in [("w", "Checkout"), ("sibling", "A sibling with quite a long name")] {
            page.state.workspaces.insert(id.into(), crate::protocol::WorkspaceDescriptor {
                id: id.into(),
                name: name.into(),
                project_id: Some("shop".into()),
                ..Default::default()
            });
        }
        page.click("Link");
        page.settle();
        let rows = |page: &mut Page| {
            let out = page.draw_tree(Vec::new());
            let row = |label: &str| {
                let node = out.nodes.iter().find(|(_, node)| node.label() == Some(label));
                node.unwrap_or_else(|| panic!("no row {label:?}")).1.bounds().unwrap()
            };
            ["Checkout", "A sibling with quite a long name", "#1 · The parser is done."].map(row)
        };
        let [short, long, message] = rows(&mut page);
        assert_eq!((short.x0, short.x1), (long.x0, long.x1));
        assert_eq!((short.x0, short.x1), (message.x0, message.x1));
        page.click("A sibling with quite a long name");
        let link = Reference::Board { workspace: "sibling".into(), post: None };
        assert_eq!(
            page.state.board.drafts["w"].text,
            link.markdown("A sibling with quite a long name board"),
        );
    }

    #[test]
    fn board_conversation_references_select_agent_and_queue_message_jump() {
        let mut page = Page::new(json!([]));
        let snapshot = crate::protocol::AgentSnapshot { id: "target".into(), ..Default::default() };
        page.state.agents.insert("target".into(), state::AgentEntry::from_snapshot(snapshot, None));
        for row in [None, Some(73)] {
            let reference = Reference::Conversation { agent: "target".into(), row };
            page.state.open_board_reference(reference).unwrap();
            assert_eq!(page.state.selected_agent_id.as_deref(), Some("target"));
            assert_eq!(page.state.pending_timeline_jump, row.map(|row| ("target".into(), row)));
        }
    }

    #[test]
    fn long_files_and_links_of_a_post_end_inside_the_panel() {
        let name = format!("{}.pdf", "notes of the second review ".repeat(6).trim_end());
        let file = crate::board::Attachment::stage("/unused", &name, b"document").unwrap();
        let link = Reference::Board { workspace: "w".into(), post: Some(9) };
        let link = link.markdown(&"a post about the checkout ".repeat(6));
        let mut page = Page::new(json!([post(1, 3, &format!("Read this.\n\n{}\n\n{link}", file.markdown()))]));
        page.settle();
        let tree = page.draw_tree(Vec::new());
        for start in ["notes of", "a post about"] {
            let chip = tree.nodes.iter().find(|(_, node)| node.label().is_some_and(|label| label.starts_with(start)));
            let bounds = chip.unwrap_or_else(|| panic!("no chip {start:?}")).1.bounds().unwrap();
            assert!(bounds.x1 <= f64::from(800.0 - MARGIN), "{start:?} ends at {}", bounds.x1);
        }
    }

    #[test]
    fn posts_and_the_scroll_bar_of_a_classic_theme_fit_beside_each_other() {
        let text = "A post with several lines of text.\n\n".repeat(8);
        let posts: Vec<_> = (1..=9).map(|id| post(id, 10 - id as i64, &text)).collect();
        let mut page = Page::new(json!(posts));
        let palette = crate::theme::Palette::for_theme(crate::theme::ThemeKind::WinXp);
        page.state.palette = palette;
        crate::theme::apply_palette(&page.ctx, "test", palette, &Default::default());
        crate::winxp::set_active(true);
        page.settle();
        let tree = page.draw_tree(Vec::new());
        crate::winxp::set_active(false);
        let bounds = |(_, node): &(egui::accesskit::NodeId, egui::accesskit::Node)| node.bounds();
        let is_post = |node: &egui::accesskit::Node| node.label().is_some_and(|label| label.contains("several lines"));
        let posts: Vec<_> = tree.nodes.iter().filter(|(_, node)| is_post(node)).filter_map(bounds).collect();
        assert!(!posts.is_empty());
        let end = 800.0 - f64::from(crate::win2k::SCROLL_BAR);
        assert!(posts.iter().all(|post| post.x1 <= end), "{posts:?} reach over {end}");
    }

    #[test]
    fn board_attachment_chip_is_removable_and_attachment_only_post_is_allowed() {
        let mut page = Page::new(json!([]));
        let file = crate::board::Attachment::stage("/unused", "sample.pdf", b"document").unwrap();
        let draft = page.state.board.drafts.entry("w".into()).or_default();
        draft.attachments.push(file.clone());
        page.click("Remove sample.pdf");
        assert!(page.state.board.drafts["w"].attachments.is_empty());
        page.state.board.drafts.get_mut("w").unwrap().attachments.push(file);
        page.click("Post");
        let call = page.submitted_post();
        assert_eq!(page.state.board.drafts["w"].pending, Some(call));
    }

    #[test]
    fn board_tab_shows_unread_badge_while_inactive_and_clears_when_opened() {
        let mut page = Page::new(json!([post(1, 5, "Initial post")]));
        // Switch away to the Files tab; Board stays subscribed for unread updates.
        page.state.explorer.active_tab = ExplorerTab::Files;
        page.settle();
        assert_eq!(page.state.board.unread_count(), 0);

        // Two new messages (1 post + 1 thread reply) arrive while on Files tab.
        page.receive(
            json!([
                post(2, 1, "New update"),
                {
                    "id": 3,
                    "parentId": 1,
                    "time": jiff::Timestamp::now().to_string(),
                    "author": "Tests",
                    "agentId": "tests",
                    "recipients": [],
                    "text": "Reply in thread"
                }
            ]),
            json!([]),
        );
        assert_eq!(page.state.board.unread_count(), 2);
        assert!(
            page.has("2 new messages"),
            "inactive Board tab should announce unread count"
        );

        // Clicking the Board tab opens it and clears the unread count.
        page.click("2 new messages");
        page.settle();
        assert_eq!(page.state.explorer.active_tab, ExplorerTab::Board);
        assert_eq!(page.state.board.unread_count(), 0);
        assert!(!page.has("2 new messages"));
    }

    #[test]
    fn long_swarm_workstream_pill_stays_inside_explorer_panel() {
        let mut page = Page::new(json!([]));
        let watch = page.state.board.watch();
        let long_title = "Very long workstream thread name ".repeat(6);
        let feed: Feed = serde_json::from_value(json!({
            "posts": [post(1, 2, "Working on it.")],
            "members": [],
            "swarm": {
                "swarmId": "swarm-1",
                "coordinatorAgentId": "coord",
                "title": "Swarm",
                "goalTitle": "Goal",
                "threads": [{ "id": "t-long", "title": long_title, "tasks": [] }]
            }
        }))
        .unwrap();
        page.state.board.receive(watch, Ok(feed));
        page.settle();
        let tree = page.draw_tree(Vec::new());
        let pill = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label().is_some_and(|l| l.starts_with("Very long workstream")))
            .expect("workstream pill node")
            .1
            .bounds()
            .expect("workstream pill bounds");
        assert!(
            pill.x1 <= 800.0 - f64::from(MARGIN) + 1.0,
            "workstream pill overflows panel right edge: {pill:?}"
        );
    }

    #[test]
    fn post_height_cache_invalidates_when_ui_font_size_shrinks_below_default() {
        let mut page = Page::new(json!([post(1, 2, "Short update.")]));
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
        page.settle();
        let key_default = page.state.board.heights.0;
        assert!(page.state.board.heights.1.contains_key(&(1, false)));

        // Shrinking below default changes ui_px while leaving ui_row unchanged.
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE - 2.0);
        page.settle();
        let key_small = page.state.board.heights.0;
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
        assert_ne!(
            key_default, key_small,
            "shrinking font size below default must invalidate board height cache key"
        );
    }
}
