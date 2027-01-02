//! Commit input for the existing branch-off worktree request.

use egui::Ui;

use crate::theme::Palette;

use super::widgets::{MenuRow, menu_row};

/// Accept a Git object ID or abbreviated ID. The backend checks that it resolves
/// uniquely to a commit in the selected project when it creates the worktree.
pub(super) fn commit_sha(input: &str) -> Option<&str> {
    let sha = input.trim();
    ((4..=64).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(sha)
}

/// Abbreviate long Git commit SHAs for compact pill and menu detail display.
pub(super) fn short_sha(sha: &str) -> &str {
    let sha = sha.trim();
    if sha.len() > 12 && sha.is_char_boundary(8) {
        &sha[..8]
    } else {
        sha
    }
}

pub(super) fn show_candidate(ui: &mut Ui, p: &Palette, sha: &str, selected: Option<&str>) -> bool {
    let sha = sha.trim();
    let detail = short_sha(sha);
    let row = MenuRow {
        label: "Use commit SHA",
        detail,
        usage_note: if detail != sha { sha } else { "" },
        announce_detail: true,
        selected: selected.is_some_and(|current| current.trim().eq_ignore_ascii_case(sha)),
        ..Default::default()
    };
    menu_row(ui, p, row).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_commit_id_syntax() {
        assert_eq!(commit_sha("  12aB  "), Some("12aB"));
        assert_eq!(commit_sha(&"a".repeat(40)).map(str::len), Some(40));
        assert_eq!(commit_sha(&"f".repeat(64)).map(str::len), Some(64));
        for bad in [
            "",
            "abc",
            "-deadbeef",
            "HEAD",
            "deadbeef^",
            "dead beef",
            "base/main",
        ] {
            assert_eq!(commit_sha(bad), None, "{bad}");
        }
        assert_eq!(commit_sha(&"0".repeat(65)), None);
    }

    #[test]
    fn abbreviates_long_commit_shas_for_display() {
        assert_eq!(short_sha("12ab"), "12ab");
        assert_eq!(short_sha("  12ab  "), "12ab");
        assert_eq!(short_sha("123456789abc"), "123456789abc");
        let full = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b";
        assert_eq!(short_sha(full), "9f86d081");
        assert_eq!(short_sha(&format!("  {full}  ")), "9f86d081");
    }

    #[test]
    fn candidate_row_shows_abbreviated_sha_for_full_commit() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let full = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b";
        let mut output = ctx.run_ui(Default::default(), |ui| {
            assert!(!show_candidate(ui, &state.palette, full, Some(&full.to_uppercase())));
        });
        output.textures_delta.clear();
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Use commit SHA"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "9f86d081"), "{texts:?}");
    }

    #[test]
    fn selected_commit_reaches_worktree_create_as_the_base() {
        use crate::protocol::{
            CreateWorkspaceParams, WorkspaceSource, WorktreeAction, build_workspace_create,
        };
        use std::process::Command;

        let root = std::env::temp_dir().join(format!("hexu-ui-w11-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(root);
        let repo = fixture.0.join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |cwd: &std::path::Path, args: &[&str]| {
            let output = Command::new("git")
                .current_dir(cwd)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", cwd.join("unused-gitconfig"))
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "--allow-empty", "-qm", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["commit", "--allow-empty", "-qm", "tip"]);

        let request = build_workspace_create(
            "request",
            &CreateWorkspaceParams {
                source: WorkspaceSource::Worktree {
                    cwd: repo.to_string_lossy().into_owned(),
                    project_id: None,
                    action: WorktreeAction::BranchOff,
                    ref_name: commit_sha(&base).map(str::to_owned),
                    branch_name: Some("review".into()),
                },
                title: None,
                agent: None,
                idempotency_key: None,
            },
        );
        let message: serde_json::Value = serde_json::from_str(&request).unwrap();
        let source = &message["message"]["source"];
        assert_eq!(source["action"], "branch-off");
        let selected = source["refName"].as_str().unwrap();
        assert_eq!(selected, base);

        let worktree = fixture.0.join("review");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-qb",
                source["branchName"].as_str().unwrap(),
                worktree.to_str().unwrap(),
                selected,
            ],
        );
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), base);
        assert_ne!(git(&repo, &["rev-parse", "HEAD"]), base);
    }
}
