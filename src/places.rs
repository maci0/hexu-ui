//! The folders on this computer that agents work in, and the projects they belong to.

use crate::folder_sizes::linked_git_worktrees;
use crate::sidebar_tree::{
    OWN_HOST_SCOPE, normalize_folder_path, parse_host_scope, project_location,
};
use crate::state::AppState;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::OnceLock;

/// Folders, each with the folder of its project.
pub type Places = BTreeMap<String, String>;

/// The folders of every workspace, project and agent. The home folder and what is above it hold
/// too much else.
pub fn places(state: &AppState) -> Places {
    let home = std::env::home_dir().unwrap_or_default();
    let mut places = Places::new();
    let mut add = |folder: &str, project: &str| {
        let folder = normalize_folder_path(folder);
        if folder.starts_with('/') && !home.starts_with(&folder) {
            let project = match normalize_folder_path(project) {
                project if project.is_empty() => folder.clone(),
                project => project,
            };
            places.entry(folder).or_insert(project);
        }
    };
    let is_here = |project_id: &str| parse_host_scope(project_id).is_none();
    for workspace in state.workspaces.values() {
        if workspace.project_id.as_deref().is_none_or(is_here) {
            let project = workspace.project_root_path.as_deref().unwrap_or_default();
            add(workspace.directory(), project);
            add(project, project);
        }
    }
    for project in state.projects.values().chain(&state.empty_projects) {
        if is_here(&project.project_id) {
            add(&project.project_root_path, "");
        }
    }
    for agent in state.agents.values() {
        let (scope, project) = project_location(agent);
        if scope == OWN_HOST_SCOPE {
            add(&agent.snapshot.cwd, &project);
            add(&project, "");
        }
    }
    places
}

/// Adds the git worktrees that lie outside their project. Reads the disk.
pub fn with_worktrees(mut places: Places) -> Places {
    let projects: BTreeSet<String> = places.values().cloned().collect();
    for project in projects {
        for worktree in linked_git_worktrees(Path::new(&project)) {
            if let Some(folder) = worktree.to_str() {
                places.entry(folder.to_owned()).or_insert_with(|| project.clone());
            }
        }
    }
    places
}

/// Where the daemon keeps its data, resolved through the bound `host.paseo-home` v1 service
/// (`HEXU_HOME > PASEO_HOME > ~/.hexu/server/paseo`, with legacy `~/.hexu/paseo` and
/// `~/.paseo` fallbacks).
#[cfg(not(target_arch = "wasm32"))]
pub fn paseo_home() -> Option<PathBuf> {
    static DEFAULT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let env_hexu = crate::paseo_home::env_setting("HEXU_HOME");
    let env_paseo = crate::paseo_home::env_setting("PASEO_HOME");
    if env_hexu.is_none() && env_paseo.is_none() {
        return DEFAULT
            .get_or_init(|| {
                let user = std::env::home_dir()?;
                let cwd = std::env::current_dir().unwrap_or_default();
                crate::paseo_home::resolve_with(
                    None,
                    None,
                    None,
                    Some(&user),
                    &cwd,
                    crate::core_services::paseo_home(),
                )
            })
            .clone();
    }
    let user = std::env::home_dir();
    let cwd = std::env::current_dir().unwrap_or_default();
    crate::paseo_home::resolve_with(
        None,
        env_hexu.as_deref(),
        env_paseo.as_deref(),
        user.as_deref(),
        &cwd,
        crate::core_services::paseo_home(),
    )
}

#[cfg(target_arch = "wasm32")]
pub fn paseo_home() -> Option<PathBuf> {
    None
}

/// `path` with links followed as far as it exists.
pub fn resolve(path: &Path) -> PathBuf {
    for above in path.ancestors() {
        if let Ok(real) = above.canonicalize() {
            return match path.strip_prefix(above) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::protocol::{AgentSnapshot, WorkspaceDescriptor};
    use crate::state::AgentEntry;
    use crate::theme::ThemeKind;

    #[test]
    fn worktrees_belong_to_their_project_and_the_home_folder_is_left_out() {
        let text = fastframe_text::detect();
        let url = "ws://127.0.0.1:1/ws".to_owned();
        let config = AppConfig::default();
        let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, config);
        let workspace = |id: &str, folder: &str, project_id: &str| WorkspaceDescriptor {
            id: id.into(),
            project_id: Some(project_id.into()),
            project_root_path: Some("/w/app".into()),
            workspace_directory: Some(folder.into()),
            ..Default::default()
        };
        for workspace in [
            workspace("a", "/w/trees/fix/", "app"),
            workspace("b", "/w/elsewhere", "host:srv_other:/w/elsewhere"),
        ] {
            state.workspaces.insert(workspace.id.clone(), workspace);
        }
        let home = std::env::home_dir().expect("home");
        let snapshot = AgentSnapshot {
            id: "c".into(),
            cwd: home.to_str().expect("utf-8").into(),
            ..Default::default()
        };
        state.agents.insert("c".into(), AgentEntry::from_snapshot(snapshot, None));
        let expected = [("/w/app", "/w/app"), ("/w/trees/fix", "/w/app")];
        let expected = expected.map(|(folder, project)| (folder.to_owned(), project.to_owned()));
        assert_eq!(places(&state), Places::from(expected));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn paseo_home_resolution_routes_through_bound_service_with_canonical_precedence() {
        use hexu_home_api::{ConflictProbe, HomeProbe, HomeSelection, PaseoHomeService, PreflightStatus};
        use std::ffi::OsStr;

        let root = std::env::temp_dir().join(format!("hexu-ui-places-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let svc = crate::core_services::paseo_home();

        // HEXU_HOME supersedes PASEO_HOME; whitespace-only env vars are ignored; default is ~/.hexu/server/paseo.
        assert_eq!(
            crate::paseo_home::resolve_with(
                None,
                Some(root.join("hexu").as_os_str()),
                Some(root.join("paseo").as_os_str()),
                Some(&root),
                &root,
                svc,
            ),
            Some(root.join("hexu/server/paseo"))
        );
        assert_eq!(
            crate::paseo_home::resolve_with(
                None,
                Some(OsStr::new(" \t\n ")),
                Some(OsStr::new("   ")),
                Some(&root),
                &root,
                svc,
            ),
            Some(root.join(".hexu/server/paseo"))
        );

        // Verify no bypass: supplying an alternate PaseoHomeService changes the selected branch.
        struct ForceUpstream;
        impl PaseoHomeService for ForceUpstream {
            fn resolve(&self, _: HomeProbe) -> HomeSelection {
                HomeSelection::UpstreamFallback
            }
            fn preflight(&self, _: ConflictProbe) -> PreflightStatus {
                PreflightStatus::Ready
            }
        }
        assert_eq!(
            crate::paseo_home::resolve_with(None, None, None, Some(&root), &root, &ForceUpstream),
            Some(root.join(".paseo"))
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
