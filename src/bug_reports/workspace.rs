//! Organizes Bug Reports workspaces under a single hexu project named
//! "hexu Bug Triage", with one workspace per bug case inside that project.

use super::Case;
use super::prompts::one_line;
use crate::protocol::{ProjectDescriptor, WorkspaceDescriptor};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Canonical hexu project name for all Bug Reports / Crash Triage workspaces.
pub const TRIAGE_PROJECT_NAME: &str = "hexu Bug Triage";

/// Read-only view of the daemon's current projects and workspaces.
pub struct WorkspaceCatalog<'a> {
    pub projects: &'a HashMap<String, ProjectDescriptor>,
    pub empty_projects: &'a [ProjectDescriptor],
    pub workspaces: &'a HashMap<String, WorkspaceDescriptor>,
}

impl<'a> WorkspaceCatalog<'a> {
    pub const fn new(
        projects: &'a HashMap<String, ProjectDescriptor>,
        empty_projects: &'a [ProjectDescriptor],
        workspaces: &'a HashMap<String, WorkspaceDescriptor>,
    ) -> Self {
        Self { projects, empty_projects, workspaces }
    }
}

/// Candidate project record normalized across `projects`, `empty_projects`, and `workspaces`.
struct ProjectEntry<'a> {
    id: &'a str,
    name: &'a str,
    root: &'a str,
}

fn known_projects<'a>(catalog: &'a WorkspaceCatalog<'a>) -> Vec<ProjectEntry<'a>> {
    let mut by_id: HashMap<&'a str, ProjectEntry<'a>> = HashMap::new();
    for project in catalog.projects.values().chain(catalog.empty_projects.iter()) {
        if project.project_id.is_empty() {
            continue;
        }
        by_id.entry(project.project_id.as_str()).or_insert(ProjectEntry {
            id: project.project_id.as_str(),
            name: project.effective_name(),
            root: project.project_root_path.as_str(),
        });
    }
    for workspace in catalog.workspaces.values() {
        let Some(id) = workspace.project_id.as_deref().filter(|id| !id.is_empty()) else { continue };
        by_id.entry(id).or_insert(ProjectEntry {
            id,
            name: workspace.effective_project_name(),
            root: workspace.project_root_path.as_deref().unwrap_or_default(),
        });
    }
    let mut entries: Vec<ProjectEntry<'a>> = by_id.into_values().collect();
    entries.sort_by_key(|entry| entry.id);
    entries
}

/// Finds an existing project to host Bug Reports workspaces.
///
/// Returns `(project_id, needs_rename)` where `needs_rename` is true when the project should be
/// renamed to [`TRIAGE_PROJECT_NAME`] before creating new workspaces.
pub fn find_triage_project(
    catalog: &WorkspaceCatalog<'_>,
    root: &Path,
    rename_failed: &HashSet<String>,
) -> Option<(String, bool)> {
    let entries = known_projects(catalog);
    let needs_rename = |entry: &ProjectEntry<'_>| {
        entry.name.trim() != TRIAGE_PROJECT_NAME && !rename_failed.contains(entry.id)
    };
    // 1. Existing project already named "hexu Bug Triage" (exact match first, then case-insensitive).
    if let Some(entry) = entries.iter().find(|entry| entry.name.trim() == TRIAGE_PROJECT_NAME) {
        return Some((entry.id.to_owned(), false));
    }
    if let Some(entry) = entries.iter().find(|entry| entry.name.trim().eq_ignore_ascii_case(TRIAGE_PROJECT_NAME)) {
        return Some((entry.id.to_owned(), needs_rename(entry)));
    }
    // 2. Existing project rooted at the configured bug reports directory.
    if !root.as_os_str().is_empty()
        && let Some(entry) = entries.iter().find(|entry| !entry.root.is_empty() && paths_match(entry.root, root))
    {
        return Some((entry.id.to_owned(), needs_rename(entry)));
    }
    None
}

/// Finds an active workspace for `case` inside `project_id` whose directory matches `case.place`.
pub fn find_case_workspace(
    catalog: &WorkspaceCatalog<'_>,
    case: &Case,
    project_id: &str,
) -> Option<String> {
    if case.place.as_os_str().is_empty() {
        return None;
    }
    let matches_case = |workspace: &WorkspaceDescriptor| {
        workspace.archiving_at.is_none()
            && workspace.project_id.as_deref() == Some(project_id)
            && workspace
                .workspace_directory
                .as_deref()
                .is_some_and(|dir| paths_match(dir, &case.place))
    };
    if let Some(ws_id) = case.workspace_id.as_deref()
        && let Some(workspace) = catalog.workspaces.get(ws_id)
        && matches_case(workspace)
    {
        return Some(ws_id.to_owned());
    }
    let mut matching: Vec<&str> = catalog
        .workspaces
        .values()
        .filter(|workspace| matches_case(workspace))
        .map(|workspace| workspace.id.as_str())
        .collect();
    matching.sort_unstable();
    matching.first().map(|id| (*id).to_owned())
}

/// Concise per-bug workspace title inside the "hexu Bug Triage" project.
pub fn workspace_title(case: &Case) -> String {
    let title = one_line(&case.title, 80);
    match (&case.issue_link, title.is_empty()) {
        (Some(issue), false) => one_line(&format!("#{} {title}", issue.number), 80),
        (Some(issue), true) => format!("#{} {}", issue.number, case.id),
        (None, false) => title,
        (None, true) => case.id.clone(),
    }
}

/// Whether `place` is a real hexu-ui bug checkout directory for `id` (never a symlink).
pub fn is_own_checkout(place: &Path, id: &str) -> bool {
    id.starts_with("hexu-ui-")
        && place.file_name().is_some_and(|name| name.to_string_lossy().starts_with(id))
        && std::fs::symlink_metadata(place).is_ok_and(|data| data.is_dir())
        && place.join("skills/hexu-ui-bug-triage/SKILL.md").is_file()
}

fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    let stripped = trimmed.trim_end_matches(['/', '\\']);
    if stripped.is_empty() && !trimmed.is_empty() {
        trimmed.to_owned()
    } else {
        stripped.to_owned()
    }
}

fn paths_match(daemon_path: &str, local_path: &Path) -> bool {
    if normalize_path(daemon_path) == normalize_path(&local_path.to_string_lossy()) {
        return true;
    }
    match (std::fs::canonicalize(daemon_path), std::fs::canonicalize(local_path)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
