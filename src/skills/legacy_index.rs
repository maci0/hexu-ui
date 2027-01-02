//! Legacy well-known indexes enumerate files instead of publishing a digest.
//! Match the skills CLI's sorted, NUL-separated path and content digest.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use url::Url;

pub(super) fn revision(
    agent: &ureq::Agent,
    index: &Value,
    name: &str,
    url: &Url,
) -> Option<String> {
    let started = Instant::now();
    digest(index, name, url, |url, remaining| {
        if started.elapsed() > Duration::from_secs(20) {
            return None;
        }
        let mut response = agent.get(url.as_str()).call().ok()?;
        if !response.status().is_success() {
            return None;
        }
        response
            .body_mut()
            .with_config()
            .limit(remaining as u64)
            .read_to_vec()
            .ok()
    })
}

fn digest(
    index: &Value,
    name: &str,
    url: &Url,
    mut fetch: impl FnMut(&Url, usize) -> Option<Vec<u8>>,
) -> Option<String> {
    let valid = |part: &str| {
        !matches!(part, "" | "." | "..")
            && !part.contains(['\\', ':', '?', '#', '%'])
            && !part.chars().any(char::is_control)
    };
    if !valid(name) || name.contains('/') {
        return None;
    }
    let mut entries = index["skills"]
        .as_array()?
        .iter()
        .filter(|row| row["name"].as_str() == Some(name));
    let entry = entries.next()?;
    if entries.next().is_some() || entry.get("digest").is_some() {
        return None;
    }
    let files = entry["files"].as_array()?;
    if files.len() > 128 {
        return None;
    }
    let mut paths = files
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    paths.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    if !paths.contains(&"SKILL.md")
        || paths.windows(2).any(|pair| pair[0] == pair[1])
        || paths.iter().any(|path| !path.split('/').all(valid))
    {
        return None;
    }
    let mut hash = Sha256::new();
    let mut remaining = 12_000_000usize;
    for path in paths {
        let mut file = url.clone();
        file.path_segments_mut()
            .ok()?
            .pop()
            .push(name)
            .extend(path.split('/'));
        let bytes = fetch(&file, remaining)?;
        remaining = remaining.checked_sub(bytes.len())?;
        hash.update(path.as_bytes());
        hash.update([0]);
        hash.update(bytes);
        hash.update([0]);
    }
    let hex: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(format!("sha256:{hex}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn file_lists_match_cli_digest_and_stay_inside_the_skill() {
        let url = Url::parse("https://example.org/.well-known/skills/index.json").unwrap();
        let index = |path| json!({"skills":[{"name":"demo","files":[path,"SKILL.md"]}]});
        let actual = digest(&index("ref/a.md"), "demo", &url, |url, _| {
            Some(match url.path() {
                "/.well-known/skills/demo/SKILL.md" => b"hello".to_vec(),
                "/.well-known/skills/demo/ref/a.md" => b"more".to_vec(),
                _ => panic!("wrong file"),
            })
        });
        assert_eq!(
            actual.unwrap(),
            "sha256:6938e0fe80f05570955d45ac90745b6bb3d26f033924a0b634b0f5d5b6130c15"
        );
        for bad in [
            "../file",
            "/absolute",
            "https://other.org/a",
            "SKILL.md",
            "%2e%2e/a",
        ] {
            assert!(digest(&index(bad), "demo", &url, |_, _| panic!("invalid path")).is_none());
        }
    }
}
