//! Finds crashes of the daemon in the log that it keeps. An error that ends it is written down
//! by the daemon itself. When a signal ends it, the process that watches over it notes that, below what
//! the runtime had to say.

use super::{CrashLog, FOLDER, Kind, MOST_FRAMES, MOST_MESSAGE, add, system};
use crate::session::write_private;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

const LOG: &str = "daemon.log";
/// Holds the time up to which the log was read, in Unix milliseconds.
const SEEN: &str = "daemon.seen";
/// How much of the end of a log is read.
const MOST_LOG: u64 = 4 * 1024 * 1024;
/// Lines of the runtime that are kept for a signal.
const MOST_LINES: usize = 40;
/// Signals that a fault ends a process with. A user, the system or a lack of memory uses others.
const FAULTS: [&str; 6] = ["SIGSEGV", "SIGABRT", "SIGBUS", "SIGILL", "SIGFPE", "SIGTRAP"];

/// Writes down the crashes since the last time, for the daemon in `home` if it is the one with the ID
/// `server`. The first time only notes from when on to look.
pub fn collect(state: &Path, home: &Path, server: &str) {
    let is_it = std::fs::read_to_string(home.join("server-id")).is_ok_and(|id| !server.is_empty() && id.trim() == server);
    if !is_it {
        return;
    }
    let dir = state.join(FOLDER);
    let now = jiff::Timestamp::now().as_millisecond();
    let seen: Option<i64> = std::fs::read_to_string(dir.join(SEEN)).ok().and_then(|text| text.trim().parse().ok());
    let mut latest = seen.unwrap_or(now);
    if let Some(seen) = seen {
        for log in newest_logs(home) {
            for (at, crash) in read(&log).into_iter().filter(|(at, _)| *at > seen) {
                if let Err(error) = add(&dir, crash, at / 1000) {
                    log::warn!("a crash of the daemon cannot be kept: {error}");
                    return;
                }
                latest = latest.max(at);
            }
        }
    }
    if seen != Some(latest)
        && let Err(error) = write_private(&dir, SEEN, latest.to_string().as_bytes())
    {
        log::warn!("the daemon log would be read again: {error}");
    }
}

/// The ends of the log and of the one before it, the older first. A full log is moved to a name with
/// the time in front.
fn newest_logs(home: &Path) -> Vec<String> {
    let files = std::fs::read_dir(home).into_iter().flatten().flatten();
    let mut old: Vec<PathBuf> = files.map(|file| file.path()).filter(|path| path.to_string_lossy().ends_with(&format!("-{LOG}"))).collect();
    old.sort();
    old.pop().into_iter().chain([home.join(LOG)]).filter_map(|path| read_end(&path).ok()).collect()
}

fn read_end(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(MOST_LOG)))?;
    let mut bytes = Vec::new();
    file.take(MOST_LOG).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The crashes in a log and when they were, in Unix milliseconds.
fn read(text: &str) -> Vec<(i64, CrashLog)> {
    let mut crashes = Vec::new();
    // What was written since the last entry without being one.
    let mut loose: VecDeque<&str> = VecDeque::new();
    for line in text.lines() {
        if !line.starts_with('{') {
            loose.push_back(line);
            if loose.len() > MOST_LINES {
                loose.pop_front();
            }
            continue;
        }
        let is_end = line.contains("\"Worker exited\"");
        if is_end || line.contains("daemon crashing\"") {
            let entry = serde_json::from_str(line).unwrap_or(Value::Null);
            let crash = if is_end { signal(&entry, &loose) } else { error(&entry) };
            crashes.extend(time(&entry).zip(crash));
        }
        // The process that watches notes the end in two entries.
        if !line.contains("\"DaemonRunner\"") {
            loose.clear();
        }
    }
    crashes
}

fn time(entry: &Value) -> Option<i64> {
    let at = &entry["time"];
    at.as_i64().or_else(|| at.as_str()?.parse::<jiff::Timestamp>().ok().map(jiff::Timestamp::as_millisecond))
}

fn log_of(entry: &Value, message: String, frames: Vec<String>) -> CrashLog {
    CrashLog {
        kind: Kind::Daemon,
        message: message.chars().take(MOST_MESSAGE).collect(),
        frames,
        version: entry["daemonVersion"].as_str().unwrap_or_default().to_owned(),
        system: system(),
        ended: true,
        ..CrashLog::default()
    }
}

/// An error that nothing in the daemon caught.
fn error(entry: &Value) -> Option<CrashLog> {
    let text = |name: &str| entry["err"][name].as_str().unwrap_or_default();
    entry["msg"].as_str().filter(|text| text.ends_with("daemon crashing"))?;
    let message = match (text("type"), text("message")) {
        ("" | "Error", "") => entry["err"].as_str().unwrap_or("An error without a message").to_owned(),
        ("" | "Error", message) => message.to_owned(),
        (kind, "") => kind.to_owned(),
        (kind, message) => format!("{kind}: {message}"),
    };
    let frames: Vec<String> = text("stack").lines().filter_map(|line| frame(line.trim().strip_prefix("at ")?)).take(MOST_FRAMES).collect();
    let location = frames.iter().find(|frame| own_function(frame).is_some()).and_then(|frame| frame.rsplit(" at ").next());
    let location = location.unwrap_or_default().to_owned();
    Some(CrashLog { location, ..log_of(entry, message, frames) })
}

/// `name (file:///a/packages/server/dist/b.js:1:2)` as `name at packages/server/dist/b.js:1:2`.
fn frame(text: &str) -> Option<String> {
    let (name, place) = match text.strip_suffix(')').and_then(|text| text.rsplit_once(" (")) {
        Some((name, place)) => (name.trim_start_matches("async "), place),
        None => ("<anonymous>", text.trim_start_matches("async ")),
    };
    let place = place.trim_start_matches("file://");
    // Where it is installed differs from computer to computer.
    let place = ["/node_modules/", "/packages/"].iter().filter_map(|mark| place.rfind(mark)).max().map_or(place, |at| &place[at + 1..]);
    let place = place.strip_prefix("node_modules/@getpaseo/").map_or_else(|| place.to_owned(), |inside| format!("packages/{inside}"));
    (!place.is_empty()).then(|| format!("{name} at {place}"))
}

/// The function of a frame if it belongs to the daemon.
pub fn own_function(frame: &str) -> Option<&str> {
    let (name, place) = frame.split_once(" at ")?;
    place.starts_with("packages/").then_some(name)
}

/// A fault in the runtime or in native code.
fn signal(entry: &Value, loose: &VecDeque<&str>) -> Option<CrashLog> {
    let name = entry["signal"].as_str().filter(|name| FAULTS.contains(name))?;
    let lines: Vec<String> = loose.iter().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty()).collect();
    let said = lines.iter().find_map(|line| line.strip_prefix("panic").and_then(|rest| rest.split_once(": ")).map(|(_, what)| what));
    let message = said.map_or_else(|| format!("The daemon ended with {name}"), |what| format!("The daemon ended with {name}: {what}"));
    Some(log_of(entry, message, lines))
}

#[cfg(test)]
mod tests {
    use super::super::load;
    use super::*;

    const ERROR: &str = r#"{"level":60,"time":2000,"pid":1,"daemonVersion":"0.23.0","err":{"type":"TypeError","message":"undefined is not an object (evaluating 'a.b')","stack":"TypeError: undefined is not an object\n    at closeTab (/opt/x/packages/server/dist/server/tabs.js:10:5)\n    at async file:///usr/lib/node_modules/@getpaseo/server/dist/run.js:7:1\n    at emit (node:events:5:1)\n    at next (/opt/x/node_modules/ws/lib/a.js:1:1)"},"msg":"Uncaught exception — daemon crashing"}"#;
    const END: &str = r#"{"level":"info","time":"1970-01-01T00:00:03Z","name":"DaemonRunner","msg":"Worker exited","code":null,"signal":"SIGSEGV","exit":"SIGSEGV"}"#;

    #[test]
    fn an_error_that_ended_the_daemon_is_found() {
        let text = format!("cut off\"}}\n{ERROR}\n{}\n", END.replace("null", "1").replace("\"SIGSEGV\"", "null"));
        let [(at, log)] = read(&text).try_into().expect("one crash, although its process ended too");
        assert_eq!((at, log.kind, log.version.as_str()), (2000, Kind::Daemon, "0.23.0"));
        assert_eq!(log.message, "TypeError: undefined is not an object (evaluating 'a.b')");
        let frames = [
            "closeTab at packages/server/dist/server/tabs.js:10:5",
            "<anonymous> at packages/server/dist/run.js:7:1",
            "emit at node:events:5:1",
            "next at node_modules/ws/lib/a.js:1:1",
        ];
        assert_eq!(log.frames, frames);
        assert_eq!(log.location, "packages/server/dist/server/tabs.js:10:5");
        // The next version has it on another line, and it is installed elsewhere.
        let next = read(&ERROR.replace(":10:5", ":44:1").replace("0.23.0", "0.24.0").replace("/opt/x/", "/home/ada/")).remove(0).1;
        assert_eq!(log.id(), next.id());
        assert_ne!(log.id(), read(&ERROR.replace("closeTab", "openTab")).remove(0).1.id());
        assert_ne!(log.id(), CrashLog { kind: Kind::Panic, ..log.clone() }.id());
        // Anything can be thrown.
        let odd = r#"{"time":1,"err":"gone","msg":"Unhandled promise rejection — daemon crashing"}"#;
        assert_eq!(read(odd).remove(0).1.message, "gone");
    }

    #[test]
    fn a_signal_is_a_crash_only_if_it_was_a_fault() {
        let runtime = "panic(main thread): Segmentation fault at address 0x3E8\n\nRegisters: rax=0x1\n";
        let before = r#"{"level":"info","time":"1970-01-01T00:00:02Z","name":"DaemonRunner","msg":"Worker IPC channel disconnected"}"#;
        let text = format!("an old line\n{{\"time\":1,\"msg\":\"x\"}}\n{runtime}{before}\n{END}\n");
        let [(at, log)] = read(&text).try_into().expect("one crash");
        assert_eq!((at, log.message.as_str()), (3000, "The daemon ended with SIGSEGV: Segmentation fault at address 0x3E8"));
        assert_eq!(log.frames, ["panic(main thread): Segmentation fault at address 0x3E8", "Registers: rax=0x1"]);
        let again = read(&text.replace("0x3E8", "0x99").replace("rax=0x1", "rax=0x2")).remove(0).1;
        assert_eq!(log.id(), again.id());
        for ended in ["SIGTERM", "SIGKILL", "SIGINT"] {
            assert!(read(&END.replace("SIGSEGV", ended)).is_empty(), "{ended}");
        }
        assert_eq!(read(END).remove(0).1.message, "The daemon ended with SIGSEGV");
    }

    #[test]
    fn only_new_crashes_of_the_connected_daemon_are_kept() {
        let state = std::env::temp_dir().join(format!("hexu-ui-daemon-{}", crate::browser::new_uuid_v4()));
        let home = state.join("home");
        std::fs::create_dir_all(&home).expect("a folder");
        let later = |millis: i64| ERROR.replace("2000", &(jiff::Timestamp::now().as_millisecond() + millis).to_string());
        std::fs::write(home.join("server-id"), "srv\n").expect("written");
        std::fs::write(home.join(LOG), ERROR).expect("written");
        collect(&state, &home, "other");
        assert!(!state.join(FOLDER).join(SEEN).exists(), "another daemon");
        collect(&state, &home, "srv");
        assert!(load(&state).is_empty(), "it was before hexu looked");
        // The log was full in between.
        std::fs::write(home.join("20260101-0000-01-daemon.log"), "").expect("written");
        std::fs::write(home.join("20260102-0000-01-daemon.log"), later(1000)).expect("written");
        std::fs::write(home.join(LOG), format!("{ERROR}\n{}\n", later(2000))).expect("written");
        for _ in 0..2 {
            collect(&state, &home, "srv");
            assert_eq!(load(&state).iter().map(|(_, log)| log.count).collect::<Vec<_>>(), [2], "each once");
        }
        std::fs::remove_dir_all(state).expect("removed");
    }
}
