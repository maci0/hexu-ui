//! All dictionary work, including loading and saving personal words, runs on the spelling worker.
use std::collections::{BTreeSet, HashSet};
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const FILE: &str = "dictionary.txt";
const MAX_WORD: usize = 40;
const TERMS: &str = "hexu egui github gitlab repo repos cli api async await backend frontend config
configs json jsonl yaml toml html css http https websocket websockets markdown wasm linux macos ios npm
typescript javascript python rustup cargo tokio sqlite docker kubernetes plugins localhost
multiline singleline checkbox checkboxes dropdown dropdowns tooltip tooltips refactor refactoring
codebase changelog screenshot screenshots autocomplete autocorrect spellcheck spellchecking
squiggles worktree worktrees subagent subagents daemon daemons keybinding keybindings keybind keybinds
unpushed uncommitted untracked symlink symlinks stdout stderr stdin tmux nvme btrfs tmpfs inotify systemd
sidebar titlebar scrollbar scrollbars navbar combobox popover popovers webview spydr paseo codex
openai anthropic oauth mcp";

struct English {
    ranked: Vec<&'static str>,
    known: HashSet<&'static str>,
}

static WORDS: LazyLock<String> = LazyLock::new(|| {
    let data = include_bytes!("../../../assets/spelling/en.gz");
    let mut words = String::new();
    flate2::read::GzDecoder::new(&data[..])
        .read_to_string(&mut words)
        .expect("embedded English dictionary");
    words
});

static ENGLISH: LazyLock<English> = LazyLock::new(|| {
    let mut ranked: Vec<_> = WORDS.lines().collect();
    let mut known: HashSet<&'static str> = ranked.iter().copied().collect();
    for term in TERMS.split_whitespace() {
        if known.insert(term) {
            ranked.push(term);
        }
    }
    English { ranked, known }
});

#[derive(Debug, PartialEq)]
pub(super) struct Word {
    pub bytes: Range<usize>,
    pub chars: Range<usize>,
}

pub(super) struct Dictionary {
    personal: BTreeSet<String>,
    ignored: HashSet<String>,
    dir: Option<PathBuf>,
}

fn read_personal(dir: &Path) -> io::Result<BTreeSet<String>> {
    match std::fs::read_to_string(dir.join(FILE)) {
        Ok(s) => Ok(s.lines().map(|s| s.trim().to_ascii_lowercase()).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

impl Dictionary {
    pub fn load(dir: Option<PathBuf>) -> Self {
        let personal = dir
            .as_deref()
            .and_then(|d| read_personal(d).ok())
            .unwrap_or_default();
        Self {
            personal,
            ignored: HashSet::new(),
            dir,
        }
    }

    pub fn accept(&mut self, word: &str, save: bool) -> io::Result<()> {
        let word = normalize(word);
        if !save {
            self.ignored.insert(word);
            return Ok(());
        }
        let dir = self
            .dir
            .as_deref()
            .ok_or_else(|| io::Error::other("no state directory"))?;
        // Merge new words from other windows. Never overwrite an unreadable dictionary.
        let _lock = crate::session::lock_private(dir, ".dictionary.lock")?;
        let mut words = read_personal(dir)?;
        words.insert(word);
        let mut data = String::new();
        for item in &words {
            data.push_str(item);
            data.push('\n');
        }
        crate::session::write_private(dir, FILE, data.as_bytes())?;
        self.personal = words;
        Ok(())
    }

    fn known(&self, word: &str) -> bool {
        ENGLISH.known.contains(word) || self.personal.contains(word) || self.ignored.contains(word)
    }

    pub fn check(&self, text: &str) -> Vec<Word> {
        let mut errors = Vec::new();
        let (mut byte, mut chars) = (0, 0);
        tokens(text, |bytes| {
            let word = normalize(&text[bytes.clone()]);
            if self.known(&word) || word.strip_suffix("'s").is_some_and(|w| self.known(w)) {
                return;
            }
            // egui cursor indices count Unicode scalars. Advance once through the original text.
            chars += text[byte..bytes.start].chars().count();
            byte = bytes.start;
            errors.push(Word {
                bytes,
                chars: chars..chars + word.len(),
            });
        });
        errors
    }
}

fn normalize(s: &str) -> String {
    s.replace('’', "'").to_ascii_lowercase()
}

pub(super) fn suggestions(word: &str) -> Vec<String> {
    let lower = normalize(word);
    if lower.is_empty() || lower.len() > MAX_WORD + 2 {
        return Vec::new();
    }
    let mut best = Vec::new();
    let mut next = Vec::new();
    // Dictionary order breaks ties. Only keep five candidates per distance.
    for &candidate in &ENGLISH.ranked {
        let limit = if next.len() == 5 { 1 } else { 2 };
        match distance(lower.as_bytes(), candidate.as_bytes(), limit) {
            Some(1) => best.push(candidate),
            Some(2) => next.push(candidate),
            _ => continue,
        }
        if best.len() == 5 {
            break;
        }
    }
    best.into_iter()
        .chain(next)
        .take(5)
        .map(|w| {
            let mut result = w.to_owned();
            if !result.is_empty() && word.starts_with(|c: char| c.is_ascii_uppercase()) {
                result[..1].make_ascii_uppercase();
            }
            result
        })
        .collect()
}

// Bounded Damerau-Levenshtein search. Only branch at a mismatch, at most twice.
fn distance(a: &[u8], b: &[u8], limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let common = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[common..], &b[common..]);
    if a.is_empty() || b.is_empty() {
        return Some(a.len() + b.len());
    }
    if limit == 0 {
        return None;
    }
    let mut best = limit + 1;
    let mut try_edit = |x: &[u8], y: &[u8]| {
        if let Some(d) = distance(x, y, limit - 1) {
            best = best.min(1 + d);
        }
    };
    try_edit(&a[1..], &b[1..]);
    try_edit(&a[1..], b);
    try_edit(a, &b[1..]);
    if a.len() >= 2 && b.len() >= 2 && a[0] == b[1] && a[1] == b[0] {
        try_edit(&a[2..], &b[2..]);
    }
    (best <= limit).then_some(best)
}

// Keep developer tokens intact: extracting alphabetic runs first would flag pieces of paths,
// URLs, flags and identifiers. Backtick runs also work while the closing fence is still missing.
fn tokens(text: &str, mut emit: impl FnMut(Range<usize>)) {
    let mut rest = text;
    let mut fence = 0;
    while !rest.is_empty() {
        let ticks = rest.bytes().take_while(|&b| b == b'`').count();
        if ticks > 0 {
            if fence == 0 {
                fence = ticks;
            } else if ticks == fence || (fence >= 3 && ticks > fence) {
                fence = 0;
            }
            rest = &rest[ticks..];
            continue;
        }

        let end = rest.find('`').unwrap_or(rest.len());
        let prose = &rest[..end];
        rest = &rest[end..];
        if fence != 0 {
            continue;
        }
        for chunk in prose.split_whitespace() {
            let bare = chunk.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if (bare.len() >= 7 && bare.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'))
                || chunk.contains(['/', '\\', '@', '_'])
                || chunk.trim_start_matches(['(', '"']).starts_with('-')
            {
                continue;
            }
            for part in chunk.split([
                '-', '–', '\u{2014}', ',', ';', ':', '(', ')', '[', ']', '!', '?',
            ]) {
                let word = part.trim_matches(|c: char| !c.is_alphanumeric());
                if !(2..=MAX_WORD).contains(&word.len())
                    || !word.starts_with(|c: char| c.is_ascii_alphabetic())
                    || !word[1..]
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || matches!(c, '\'' | '’'))
                {
                    continue;
                }
                // All slices still point into the original UTF-8 draft.
                let start = word.as_ptr() as usize - text.as_ptr() as usize;
                emit(start..start + word.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_developer_text_including_unfinished_fences() {
        let text = r#"Before `wrng wrng` and ``wrng ` wrng``
```rust
let wrng = "wrng"; // `wrng`
```
http://wrng.io https://wrng.io?a=wrng file:///tmp/wrng (src/wrng.rs) /tmp/wrng
C:\wrng\wrng.rs ./.wrng snake_case camelCase PascalCase ALL_CAPS CONST
0xdeadbeef deadbeef 42abc aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee
--locked --wrng=wrng -wrng @maci @wrng-wrng wrng@wrng.com
after, **prose** ```
wrng"#;
        let mut words = Vec::new();
        tokens(text, |span| words.push(&text[span]));
        assert_eq!(words, ["Before", "and", "after", "prose"]);
    }

    #[test]
    fn unicode_offsets_and_english_contractions() {
        let text = "🦀 café, don’t flag Rust's code. (Wrold!)\n🌍 wrold.";
        let errors = Dictionary::load(None).check(text);
        assert_eq!(errors.len(), 2, "{errors:?}");
        for (span, word) in errors.iter().zip(["Wrold", "wrold"]) {
            assert_eq!(&text[span.bytes.clone()], word);
            assert_eq!(
                text.chars()
                    .skip(span.chars.start)
                    .take(span.chars.len())
                    .collect::<String>(),
                word
            );
        }
    }

    #[test]
    fn adjacent_transpositions_distance_then_frequency_and_case() {
        assert_eq!(distance(b"recieve", b"receive", 2), Some(1));
        assert_eq!(distance(b"wroldd", b"world", 2), Some(2));
        assert_eq!(distance(b"abcdef", b"xyzdef", 2), None);
        assert_eq!(suggestions("Teh")[0], "The");
        assert_eq!(suggestions("recieve")[0], "receive");
        assert!(suggestions("wroldd").contains(&"world".to_owned()));
        let choices = suggestions("speling");
        assert_eq!(choices.len(), 5);
        assert_eq!(choices[0], "spelling");
        assert!(suggestions("heux").contains(&"hexu".to_owned()));
        assert!(suggestions("worktre").contains(&"worktree".to_owned()));
        assert!(suggestions("").is_empty());
        assert!(Dictionary::load(None).check("hexu sidebar titlebar uncommitted toml").is_empty());
    }

    #[test]
    fn only_personal_words_survive_reload_and_bad_files_are_not_overwritten() {
        let dir = std::env::temp_dir().join(format!(
            "hexu-spelling-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let load = || Dictionary::load(Some(dir.clone()));
        let mut dict = load();
        let mut other_window = load();
        let text = "mispell hexutest";
        assert_eq!(dict.check(text).len(), 2);
        dict.accept("Mispell", false).unwrap();
        assert!(!dir.exists());
        dict.accept("Hexutest", true).unwrap();
        dict.accept("hexutest", true).unwrap();
        assert!(dict.check(text).is_empty());
        other_window.accept("testwordz", true).unwrap();
        let errors = load().check(text);
        assert_eq!(errors.len(), 1);
        assert_eq!(&text[errors[0].bytes.clone()], "mispell");
        let file = dir.join(FILE);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "hexutest\ntestwordz\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(&file, [0xff]).unwrap();
        assert!(dict.accept("another", true).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), [0xff]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
