//! Keeps an agent in the folder of its bug: its commands have no network, can write only there, and
//! see nothing else of the home folder. A user who is there can let them reach a host. Nothing lets a
//! command run outside.
//!
//! The daemon starts the agent, so this is a set of options for it. Only Claude Code can be kept in
//! this way. Codex goes on using the servers and apps that the user has set up for it, whatever the
//! daemon asks for, and the other agents have no sandbox.

use super::needs::Check;
use super::tools::{find, run};
use crate::protocol::{Sandbox, ServerFeatures};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Edits in the folder need no answer, and those outside of it do.
pub const MODE: &str = "acceptEdits";
/// The tools of the agent. Others could leave the sandbox, such as those that start a language server
/// or write to other sessions.
const TOOLS: &str = "Bash,BashOutput,KillShell,Read,Edit,Write,NotebookEdit,Glob,Grep,Agent,Task,TaskCreate,TaskGet,TaskList,TaskOutput,TaskStop,TaskUpdate,TodoWrite";
/// Tools that a user can say yes or no to.
const ASKING_TOOLS: &str = "AskUserQuestion,WebFetch,WebSearch";
/// Programs that a build uses. What belongs to them can be in the home folder.
const PROGRAMS: [&str; 7] = ["cargo", "rustc", "cc", "clang", "git", "bun", "node"];

/// Why an agent of `provider` cannot be kept in a sandbox, if so. `check` is what [`check`] found.
pub fn problem(provider: &str, check: Option<&Check>, features: ServerFeatures) -> Option<&'static str> {
    if provider != "claude" {
        Some("Only Claude Code can be kept in a sandbox")
    } else if !features.tool_policy_evaluation {
        Some("The sandbox needs server version 0.21 or newer")
    } else if check.is_none_or(|check| !check.met) {
        Some("The sandbox does not work on this computer yet, as the requirements in the settings show")
    } else {
        None
    }
}

/// Whether this computer can make a sandbox. The error says what is wrong. Runs programs.
pub fn try_out() -> Result<&'static str, String> {
    const QUICK: Duration = Duration::from_secs(10);
    if cfg!(target_os = "macos") {
        return Ok("Part of macOS");
    }
    if !cfg!(target_os = "linux") {
        return Err("Not available on this system".into());
    }
    let missing: Vec<&str> = [("bwrap", "bubblewrap"), ("socat", "socat")].into_iter().filter(|(name, _)| find(name).is_none()).map(|(_, name)| name).collect();
    if !missing.is_empty() {
        let verb = if missing.len() > 1 { "are" } else { "is" };
        return Err(format!("{} {verb} not installed", missing.join(" and ")));
    }
    // Some systems have the program and forbid what it does.
    let mut probe = Command::new(find("bwrap").unwrap_or_default());
    probe.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--unshare-net", "--unshare-pid", "true"]);
    run(&mut probe, QUICK).map(|_| "bubblewrap").map_err(|error| format!("bubblewrap does not work here: {error}"))
}

/// What the agent of the bug in `place` is started with. Nobody answers its questions if it works
/// `alone`. Looks at files.
pub fn of(place: &Path, alone: bool) -> Sandbox {
    let home = crate::plugins::real_user_home();
    let cargo = std::env::var_os("CARGO_HOME").map_or_else(|| home.join(".cargo"), PathBuf::from);
    let rustup = std::env::var_os("RUSTUP_HOME").map_or_else(|| home.join(".rustup"), PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    // `~/.local/bin` can be a link to another folder there.
    let path: Vec<PathBuf> = std::env::split_paths(&path).flat_map(|path| [path.canonicalize().unwrap_or_default(), path]).collect();
    let programs: Vec<PathBuf> = PROGRAMS.iter().filter_map(|name| find(name)?.canonicalize().ok()).collect();
    let mut readable = vec![place.to_owned(), rustup.clone(), home.join(".gitconfig"), home.join(".config/git")];
    // Without the file with the logins.
    readable.extend(["bin", "registry", "git", "config.toml", "config"].map(|name| cargo.join(name)));
    readable.extend(tool_folders(&home, &path, &programs));
    readable.retain(|path| *path != cargo);
    let other = crate::places::paseo_home().into_iter().chain(["/mnt", "/media", "/run/media"].map(PathBuf::from));
    let hidden = std::iter::once(home.clone()).chain(other.filter(|path| !path.starts_with(&home))).collect();
    let is_there = |path: &PathBuf| path.exists();
    let (hidden, readable) = (texts(hidden, is_there), texts(readable, is_there));
    let env = [("CARGO_HOME", &cargo), ("RUSTUP_HOME", &rustup)];
    let env = env.into_iter().filter(|(_, path)| path.is_dir()).map(|(name, path)| (name.to_owned(), path.to_string_lossy().into_owned()));
    let mut env: BTreeMap<String, String> = env.collect();
    env.insert("CARGO_NET_OFFLINE".into(), "true".into());
    Sandbox { config: options(&hidden, &readable, alone), env }
}

/// Each path that counts once, as text.
fn texts(paths: Vec<PathBuf>, counts: impl Fn(&PathBuf) -> bool) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    for path in paths.into_iter().filter(counts) {
        let text = path.to_string_lossy().into_owned();
        if !texts.contains(&text) {
            texts.push(text);
        }
    }
    texts
}

/// The folders in `home` that hold programs: those in the search path, and those where the programs of
/// a build really are.
fn tool_folders(home: &Path, path: &[PathBuf], programs: &[PathBuf]) -> Vec<PathBuf> {
    // Such as `~/.local/share/mise/installs/rust/1.98` for its `bin/cargo`.
    let roots = programs.iter().filter_map(|program| program.parent()?.parent()).map(Path::to_owned);
    // These hold more than programs. In `~/.cargo` it is the file with the logins.
    let is_own = |folder: &PathBuf| {
        let inside = folder.strip_prefix(home).ok().filter(|inside| !inside.as_os_str().is_empty());
        inside.is_some_and(|inside| ![".cargo", ".local", ".local/share", ".config", ".cache"].iter().any(|shared| inside == Path::new(shared)))
    };
    path.iter().cloned().chain(roots).filter(is_own).collect()
}

/// The options as the daemon hands them to Claude Code.
fn options(hidden: &[String], readable: &[String], alone: bool) -> serde_json::Map<String, serde_json::Value> {
    let tools = if alone { TOOLS.to_owned() } else { format!("{TOOLS},{ASKING_TOOLS}") };
    let mut config = json!({
        // The daemon adds its own tools, which start agents and terminals, unless there is a server
        // with their name.
        "mcpServers": { "paseo": { "type": "stdio", "command": "true", "args": [] } },
        "providerOptions": {
            "extraArgs": { "strict-mcp-config": null, "tools": tools },
            "disallowedTools": ["mcp__*"],
            "sandbox": {
                "enabled": true,
                "failIfUnavailable": true,
                "autoAllowBashIfSandboxed": true,
                "allowUnsandboxedCommands": false,
                "network": { "allowedDomains": [] },
                "filesystem": { "denyRead": hidden, "allowRead": readable },
            },
            "settings": { "permissions": { "deny": ["Read(~/.ssh/**)", "Read(~/.gnupg/**)", "Read(~/.config/gh/**)"] } },
        },
        // Claude Code also asks about commands in the sandbox if it cannot tell beforehand what they do,
        // such as a loop over file names.
        "toolPolicy": { "preapproved": [{ "kind": "tool", "name": "Bash" }] },
    });
    if alone {
        // Whatever else would ask is refused, as nobody is there to answer.
        config["toolPolicy"]["unmatched"] = json!("deny");
    }
    if let serde_json::Value::Object(config) = config { config } else { serde_json::Map::new() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::needs::Need;

    fn check(met: bool) -> Check {
        Check { need: Need::Sandbox, met, text: String::new(), command: None }
    }

    #[test]
    fn only_an_agent_that_stays_inside_counts() {
        let features = ServerFeatures { tool_policy_evaluation: true, ..ServerFeatures::default() };
        assert_eq!(problem("claude", Some(&check(true)), features), None);
        assert!(problem("codex", Some(&check(true)), features).is_some_and(|text| text.contains("Claude Code")));
        assert!(problem("claude", Some(&check(true)), ServerFeatures::default()).is_some_and(|text| text.contains("0.21")));
        for unknown in [None, Some(&check(false))] {
            assert!(problem("claude", unknown, features).is_some_and(|text| text.contains("requirements")));
        }
    }

    #[test]
    fn the_agent_that_works_alone_can_ask_for_nothing() {
        let (hidden, readable) = (["/home/ada".to_owned()], ["/home/ada/bugs/1".to_owned()]);
        let (alone, watched) = (options(&hidden, &readable, true), options(&hidden, &readable, false));
        let shell = json!([{"kind": "tool", "name": "Bash"}]);
        assert_eq!(alone["toolPolicy"], json!({"preapproved": shell, "unmatched": "deny"}));
        assert_eq!(watched["toolPolicy"], json!({"preapproved": shell}), "the user is asked about the rest");
        for (config, asks) in [(&alone, false), (&watched, true)] {
            let options = &config["providerOptions"];
            let sandbox = &options["sandbox"];
            assert_eq!((&sandbox["enabled"], &sandbox["failIfUnavailable"]), (&json!(true), &json!(true)), "never without it");
            assert_eq!(sandbox["allowUnsandboxedCommands"], json!(false), "the shell is approved only for the sandbox");
            assert_eq!(sandbox["network"]["allowedDomains"], json!([]));
            assert_eq!(sandbox["filesystem"], json!({"denyRead": hidden, "allowRead": readable}));
            let tools = options["extraArgs"]["tools"].as_str().unwrap_or_default();
            assert_eq!(tools.split(',').any(|tool| tool == "WebFetch"), asks);
            assert!(!["LSP", "SendMessage", "Monitor", "Skill", "RemoteTrigger"].iter().any(|tool| tools.split(',').any(|other| other == *tool)));
            assert_eq!(options["disallowedTools"], json!(["mcp__*"]));
            assert!(config["mcpServers"]["paseo"].is_object(), "the tools of the daemon stay out");
        }
    }

    #[test]
    fn only_folders_of_programs_can_be_read_in_the_home_folder() {
        let home = Path::new("/home/ada");
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        let path = paths(&["/usr/bin", "/home/ada", "/home/ada/bin", "/home/ada/.cargo/bin", "/home/other/bin", ""]);
        let programs = paths(&["/usr/bin/git", "/home/ada/bin/cc", "/home/ada/.local/bin/node", "/home/ada/.cargo/bin/rustup", "/home/ada/.local/share/mise/rust/1.98/bin/cargo"]);
        let expected = paths(&["/home/ada/bin", "/home/ada/.cargo/bin", "/home/ada/.local/share/mise/rust/1.98"]);
        assert_eq!(tool_folders(home, &path, &programs), expected);
    }

    #[test]
    fn the_logins_of_cargo_stay_hidden() {
        let place = std::env::temp_dir();
        let sandbox = of(&place, true);
        let files = &sandbox.config["providerOptions"]["sandbox"]["filesystem"];
        let readable: Vec<&str> = files["allowRead"].as_array().into_iter().flatten().filter_map(|path| path.as_str()).collect();
        assert_eq!(readable.first().copied(), place.to_str());
        let home = crate::plugins::real_user_home();
        assert!(files["denyRead"].as_array().is_some_and(|paths| paths.iter().any(|path| path.as_str() == home.to_str())));
        assert!(!readable.iter().any(|path| home.starts_with(path) || Path::new(path) == home.join(".cargo") || path.contains("credentials")));
        assert_eq!(sandbox.env.get("CARGO_NET_OFFLINE").map(String::as_str), Some("true"));
    }
}
