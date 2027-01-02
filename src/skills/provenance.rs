//! Local installation records describe origin, but never authorize an update.
use super::{Source, catalog, https_url, is_hex, read_limited};
use serde::Deserialize;
use std::path::Path;

impl Source {
    pub fn revision(&self) -> Option<(&'static str, &str)> {
        [
            ("Commit", &self.commit),
            ("Folder revision", &self.skill_folder_hash),
            ("Digest", &self.well_known_digest),
            ("Content hash", &self.computed_hash),
        ]
        .into_iter()
        .find(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key, value.as_str()))
    }
}

fn record(path: &Path) -> Option<String> {
    path.symlink_metadata()
        .ok()?
        .is_file()
        .then(|| read_limited(path, 64 * 1024).ok())?
}

#[derive(Deserialize)]
struct Skillfish {
    owner: String,
    repo: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    sha: String,
}

fn skillfish(dir: &Path) -> Option<Source> {
    let data: Skillfish = serde_json::from_str(&record(&dir.join(".skillfish.json"))?).ok()?;
    let valid = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if !valid(&data.owner) || !valid(&data.repo) {
        return None;
    }
    let source = format!("{}/{}", data.owner, data.repo);
    let mut path = data.path.trim_matches('/').to_owned();
    if !path.is_empty() {
        path.push('/');
    }
    path.push_str("SKILL.md");
    Some(Source {
        source_url: format!("https://github.com/{source}"),
        source,
        source_type: "Skillfish".into(),
        skill_path: path,
        source_ref: data.branch,
        commit: data.sha,
        ..Default::default()
    })
}

fn git(dir: &Path) -> Option<Source> {
    let git = dir.join(".git");
    if !git.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let config = record(&git.join("config"))?;
    let mut origin = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            origin = line == "[remote \"origin\"]";
        } else if origin
            && let Some(("url", raw)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
        {
            let raw = raw.trim_end_matches(".git");
            let url = match raw.strip_prefix("git@github.com:") {
                Some(repo) => https_url(&format!("https://github.com/{repo}"))?,
                None => https_url(raw)?,
            };
            let head = record(&git.join("HEAD")).unwrap_or_default();
            return Some(Source {
                source: format!("{}{}", url.host_str()?, url.path()),
                source_url: url.into(),
                source_type: "Git checkout".into(),
                source_ref: head
                    .trim()
                    .strip_prefix("ref: refs/heads/")
                    .unwrap_or_default()
                    .into(),
                commit: if is_hex(head.trim(), 40) {
                    head.trim().into()
                } else {
                    String::new()
                },
                ..Default::default()
            });
        }
    }
    None
}

pub(super) fn local_source(dir: &Path) -> Option<Source> {
    if let Some(source) = skillfish(dir).or_else(|| git(dir)) {
        return Some(source);
    }
    let (source, kind) = if dir.join(catalog::MANIFEST).is_file() {
        ("Hexu", "Managed installation")
    } else if dir.join(catalog::LEGACY_MANIFEST).is_file() {
        ("Paseo", "Managed installation")
    } else if dir.parent()?.ends_with("skills/.system") {
        ("Codex", "System skill")
    } else if dir.parent()?.parent()?.ends_with(".claude/skills/synced") {
        ("Claude", "Synced installation")
    } else {
        return None;
    };
    Some(Source {
        source: source.into(),
        source_type: kind.into(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn local_records_describe_the_source_without_claiming_cli_management() {
        let root = std::env::temp_dir().join(crate::client::next_req_id("skill-record"));
        fs::create_dir_all(&root).unwrap();
        assert!(local_source(&root).is_none());
        fs::write(root.join(".skillfish.json"),
            r#"{"owner":"example","repo":"tools","path":"skills/demo","branch":"main","sha":"abc"}"#).unwrap();
        let source = local_source(&root).unwrap();
        assert_eq!(source.source, "example/tools");
        assert_eq!(source.skill_path, "skills/demo/SKILL.md");
        assert_eq!(source.source_ref, "main");
        assert!(super::super::target(&source).is_none());

        fs::remove_file(root.join(".skillfish.json")).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(
            root.join(".git/config"),
            "[remote \"origin\"]\nurl = git@github.com:example/tools.git\n",
        )
        .unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let git = local_source(&root).unwrap();
        assert_eq!(git.source_url, "https://github.com/example/tools");
        assert_eq!(git.source_ref, "main");
        fs::remove_dir_all(root).unwrap();
    }
}
