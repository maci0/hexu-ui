use crate::display::home_relative;
use crate::icons::Icon;
use crate::protocol::ToolCallDetail;
use crate::theme::Palette;
use crate::ui::timeline_tasks::resolve_tool_icon;
use crate::ui::widgets::{paint_icon, paint_spinner};
use egui::{Pos2, Ui};
use std::borrow::Cow;
use std::path::Path;

/// Paints the icon of a call, or a spinner or a cross for one that is running or has failed.
pub fn paint_call_icon(
    ui: &Ui,
    p: &Palette,
    at: Pos2,
    icon: Icon,
    (running, failed): (bool, bool),
    anim_time: f64,
) {
    if running {
        paint_spinner(ui.painter(), at, 5.5, p.dot_running, anim_time);
    } else if failed {
        let danger = p.status_text(p.status_danger, ui.stack().bg_color());
        paint_icon(ui, Icon::CircleX, at, 16.0, danger);
    } else {
        paint_icon(ui, icon, at, 16.0, p.foreground_muted);
    }
}

/// The icon of a tool call. With `by_program` a shell or MCP call shows what it runs.
pub fn tool_row_icon(label: &str, detail: Option<&ToolCallDetail>, by_program: bool) -> Icon {
    let program = by_program.then(|| resolve_tool_icon(label, detail)).flatten();
    program.unwrap_or_else(|| tool_icon(label, detail))
}

/// Single-line tool target and whether it is a path.
pub fn tool_target<'a>(
    summary: &'a str,
    detail: Option<&ToolCallDetail>,
    cwd: Option<&str>,
) -> (Cow<'a, str>, bool) {
    match detail.map_or("", |d| d.kind.as_str()) {
        "shell" => (short_command(summary, cwd), false),
        "read" | "edit" | "write" => (home_relative(Path::new(relative_path(summary, cwd))).into(), true),
        _ => (summary.into(), false),
    }
}

fn tool_icon(label: &str, detail: Option<&ToolCallDetail>) -> Icon {
    // No daemon-supplied icon for these.
    match label {
        "Task notification" => return Icon::Bell,
        "Sleep" => return Icon::Clock,
        "Task" => return Icon::Bot,
        "Task stop" => return Icon::CircleStop,
        _ => {}
    }
    match detail.map_or("", |d| d.kind.as_str()) {
        "shell" | "worktree_setup" => Icon::SquareTerminal,
        "read" => Icon::Eye,
        "edit" | "write" => Icon::Pencil,
        "search" => Icon::Search,
        "fetch" => Icon::Globe,
        "sub_agent" => match crate::subagents::classify_internal_subagent_call(label, detail)
            .map(|call| call.action)
        {
            Some(crate::subagents::InternalSubagentAction::Message) => Icon::MessageSquare,
            Some(crate::subagents::InternalSubagentAction::Wait) => Icon::Clock,
            Some(crate::subagents::InternalSubagentAction::Stop) => Icon::CircleStop,
            _ => Icon::Bot,
        },
        "plan" => Icon::ListChecks,
        _ => {
            if let Some(call) = crate::subagents::classify_internal_subagent_call(label, detail) {
                return match call.action {
                    crate::subagents::InternalSubagentAction::Message => Icon::MessageSquare,
                    crate::subagents::InternalSubagentAction::Wait => Icon::Clock,
                    crate::subagents::InternalSubagentAction::Stop => Icon::CircleStop,
                    _ => Icon::Bot,
                };
            }
            match detail.and_then(|d| d.icon.as_deref()).unwrap_or_default() {
                "square_terminal" => Icon::SquareTerminal,
                "eye" => Icon::Eye,
                "pencil" => Icon::Pencil,
                "search" => Icon::Search,
                "bot" => Icon::Bot,
                "sparkles" => Icon::Sparkles,
                "brain" => Icon::Brain,
                "mic_vocal" => Icon::MicVocal,
                _ => named_tool_icon(label),
            }
        }
    }
}

/// An icon for a tool known only by its name.
fn named_tool_icon(label: &str) -> Icon {
    let label = label.to_lowercase();
    label
        .split(|c: char| !c.is_alphanumeric())
        .find_map(|word| {
            Some(match word {
                "agent" | "agents" | "subagent" | "subagents" | "swarm" | "delegate" => Icon::Bot,
                "message" => Icon::MessageSquare,
                "browser" | "web" => Icon::Globe,
                "terminal" | "terminals" | "script" | "scripts" | "execute" => Icon::SquareTerminal,
                "schedule" | "schedules" | "heartbeat" => Icon::Clock,
                "workspace" | "workspaces" => Icon::Folder,
                "search" => Icon::Search,
                "monitor" => Icon::Eye,
                "task" | "todo" => Icon::ListChecks,
                "question" | "questions" => Icon::MessageCircleQuestionMark,
                _ => return None,
            })
        })
        .unwrap_or(Icon::Wrench)
}

/// `path` in at most `columns` characters where its last part allows it: folders are left out from
/// the start, so the file name stays.
pub fn shorten_path(path: &str, columns: usize) -> Cow<'_, str> {
    let length = path.chars().count();
    if length <= columns {
        return Cow::Borrowed(path);
    }
    let mut parts = path.match_indices('/').map(|(at, _)| &path[at..]);
    let end = parts.clone().find(|end| end.chars().count() < columns);
    match end.or_else(|| parts.next_back()) {
        Some(end) => Cow::Owned(format!("…{end}")),
        None => Cow::Borrowed(path),
    }
}

/// `path` relative to the workspace when it is inside it.
pub fn relative_path<'a>(path: &'a str, cwd: Option<&str>) -> &'a str {
    cwd.filter(|cwd| !cwd.is_empty())
        .and_then(|cwd| path.strip_prefix(cwd.trim_end_matches('/')))
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
}

/// `command` without the step into the workspace that agents put before it, or with a shorter one
/// when it goes to a folder inside.
fn short_command<'a>(command: &'a str, cwd: Option<&str>) -> Cow<'a, str> {
    let step = || {
        let cwd = cwd.filter(|cwd| !cwd.is_empty())?;
        let rest = command.strip_prefix("cd ")?.strip_prefix(cwd.trim_end_matches('/'))?;
        let inside = rest.strip_prefix('/').unwrap_or(rest);
        let next = inside.trim_start();
        match next.strip_prefix("&&").or_else(|| next.strip_prefix(';')) {
            Some(next) => Some(Cow::Borrowed(next.trim_start())).filter(|next| !next.is_empty()),
            None if inside.len() < rest.len() && !next.is_empty() => {
                Some(Cow::Owned(format!("cd {inside}")))
            }
            None => None,
        }
    };
    step().unwrap_or(Cow::Borrowed(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_path_keeps_its_file_name() {
        assert_eq!(shorten_path("src/ui/mod.rs", 13), "src/ui/mod.rs");
        assert_eq!(shorten_path("src/ui/mod.rs", 11), "…/ui/mod.rs");
        assert_eq!(shorten_path("src/ui/mod.rs", 10), "…/mod.rs");
        // The painter cuts what is still too long.
        assert_eq!(shorten_path("src/ui/mod.rs", 4), "…/mod.rs");
        assert_eq!(shorten_path("mod.rs", 4), "mod.rs");
    }

    #[test]
    fn a_command_is_shown_without_the_step_into_the_workspace() {
        let short = |command| short_command(command, Some("/home/dev/app"));
        assert_eq!(short("cd /home/dev/app && bun test"), "bun test");
        assert_eq!(short("cd /home/dev/app/; ls"), "ls");
        assert_eq!(short("cd /home/dev/app/web && ls"), "cd web && ls");
        assert_eq!(short("cd /home/dev/apple && ls"), "cd /home/dev/apple && ls");
        assert_eq!(short("cd /home/dev/app"), "cd /home/dev/app");
        assert_eq!(short_command("cd / && ls", None), "cd / && ls");
    }

    #[test]
    fn paths_inside_the_workspace_are_relative() {
        assert_eq!(relative_path("/w/app/src/a.rs", Some("/w/app")), "src/a.rs");
        assert_eq!(relative_path("/w/app/src/a.rs", Some("/w/app/")), "src/a.rs");
        assert_eq!(relative_path("/w/apple/a.rs", Some("/w/app")), "/w/apple/a.rs");
        assert_eq!(relative_path("src/a.rs", None), "src/a.rs");
    }

    #[test]
    fn internal_subagent_tool_icons_cover_all_providers() {
        assert_eq!(tool_icon("Agent", None), Icon::Bot);
        assert_eq!(tool_icon("spawn_agent", None), Icon::Bot);
        assert_eq!(tool_icon("invoke_subagent", None), Icon::Bot);
        assert_eq!(tool_icon("subagent", None), Icon::Bot);
        assert_eq!(tool_icon("delegate_to_agent", None), Icon::Bot);
        assert_eq!(tool_icon("run_workflow", None), Icon::Bot);
        assert_eq!(tool_icon("swarm", None), Icon::Bot);
        assert_eq!(tool_icon("SendMessage", None), Icon::MessageSquare);
        assert_eq!(tool_icon("send_input", None), Icon::MessageSquare);
        assert_eq!(tool_icon("send_message", None), Icon::MessageSquare);
        assert_eq!(tool_icon("post_message", None), Icon::MessageSquare);
        assert_eq!(tool_icon("Board post", None), Icon::MessageSquare);
        assert_eq!(tool_icon("Read board", None), Icon::MessageSquare);
        assert_eq!(tool_icon("wait_agent", None), Icon::Clock);
        assert_eq!(tool_icon("close_agent", None), Icon::CircleStop);
        assert_eq!(tool_icon("TaskStop", None), Icon::CircleStop);
    }
}
