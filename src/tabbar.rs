use crate::state::AppState;
use crate::tabs_layout::TabGroupColor;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::{
    fs::{DirBuilderExt, MetadataExt},
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List,
    Create {
        name: Option<String>,
        color: Option<TabGroupColor>,
        tabs: Vec<String>,
    },
    Update {
        group: String,
        name: Option<String>,
        color: Option<TabGroupColor>,
        collapsed: Option<bool>,
    },
    Add {
        group: String,
        tabs: Vec<String>,
    },
    Remove {
        tabs: Vec<String>,
    },
    Ungroup {
        group: String,
    },
}

#[derive(serde::Serialize)]
struct Tab<'a> {
    id: &'a str,
    title: Option<&'a str>,
    pinned: bool,
    group: Option<&'a str>,
}

fn apply(state: &mut AppState, request: Request) -> Result<Value, String> {
    // Commands change group membership but never pins. Validate against the
    // original workspace tabs and fill in their groups after the command.
    let tabs = state.workspace_tabs();
    let mut open: HashMap<_, _> = tabs.iter().map(|id| (id.as_str(), (false, None))).collect();
    for id in state.tab_groups.pinned_tabs() {
        if let Some((pinned, _)) = open.get_mut(id.as_str()) {
            *pinned = true;
        }
    }
    let check_group = |id: &str| {
        state
            .tab_groups
            .get(id)
            .filter(|group| group.members.iter().any(|tab| open.contains_key(tab.as_str())))
            .ok_or_else(|| format!("Group {id} has no tabs in the active workspace"))
    };
    let check_tabs = |ids: &[String], grouping: bool| {
        if ids.is_empty() {
            return Err("Supply at least one tab ID".to_owned());
        }
        for id in ids {
            let Some((pinned, _)) = open.get(id.as_str()) else {
                return Err(format!("Tab {id} is not open in the active workspace"));
            };
            if grouping && *pinned {
                return Err(format!("Tab {id} is pinned"));
            }
        }
        Ok(())
    };
    match request {
        Request::List => {}
        Request::Create { name, color, tabs } => {
            check_tabs(&tabs, true)?;
            let group = state.create_tab_group(Some(tabs[0].clone()), name);
            for tab in &tabs[1..] {
                state.add_tab_to_group(tab, &group);
            }
            if let Some(color) = color {
                state.set_tab_group_color(&group, color);
            }
        }
        Request::Update {
            group,
            name,
            color,
            collapsed,
        } => {
            let was_collapsed = check_group(&group)?.collapsed;
            if let Some(name) = name {
                state.rename_tab_group(&group, name);
            }
            if let Some(color) = color {
                state.set_tab_group_color(&group, color);
            }
            if collapsed.is_some_and(|collapsed| collapsed != was_collapsed) {
                state.toggle_tab_group_collapsed(&group);
            }
        }
        Request::Add { group, tabs } => {
            check_group(&group)?;
            check_tabs(&tabs, true)?;
            for tab in tabs {
                state.add_tab_to_group(&tab, &group);
            }
        }
        Request::Remove { tabs } => {
            check_tabs(&tabs, false)?;
            for tab in tabs {
                state.remove_tab_from_group(&tab);
            }
        }
        Request::Ungroup { group } => {
            check_group(&group)?;
            state.ungroup_tabs(&group);
        }
    }
    let mut groups = Vec::new();
    for group in &state.tab_groups.groups {
        let mut visible = false;
        for id in &group.members {
            if let Some((_, first)) = open.get_mut(id.as_str()) {
                first.get_or_insert(group.id.as_str());
                visible = true;
            }
        }
        if visible {
            groups.push(group);
        }
    }
    let tabs: Vec<_> = tabs
        .iter()
        .map(|id| {
            let (pinned, group) = open[id.as_str()];
            Tab {
                id,
                title: state.agents.get(id).map(|agent| agent.snapshot.display_title()),
                pinned,
                group,
            }
        })
        .collect();
    Ok(json!({
        "instance": crate::host::instance(),
        "workspace": state.selected_workspace_id,
        "tabs": tabs,
        "groups": groups,
    }))
}

fn socket_dir() -> io::Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    let path = PathBuf::from(format!("/tmp/hexu-ui-tabbar-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe tab bar socket directory",
        ));
    }
    Ok(path)
}

struct Job {
    request: Request,
    reply: crossbeam_channel::Sender<Result<Value, String>>,
    expires: crate::time::Instant,
}

pub struct Server {
    socket: PathBuf,
    jobs: crossbeam_channel::Receiver<Job>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Server {
    pub fn start(ctx: egui::Context) -> io::Result<Self> {
        let socket = socket_dir()?.join(format!("{}.sock", crate::host::instance()));
        if socket.exists() && UnixStream::connect(&socket).is_err() {
            fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        let (tx, jobs) = crossbeam_channel::bounded(1);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = Self {
            socket,
            jobs,
            stop: stop.clone(),
        };
        std::thread::Builder::new()
            .name("tabbar".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    if let Err(err) = serve(stream, &tx, &ctx) {
                        log::debug!("tab bar request: {err}");
                    }
                }
            })?;
        Ok(server)
    }

    pub fn poll(&self, state: &mut AppState) {
        while let Ok(job) = self.jobs.try_recv() {
            if crate::time::Instant::now() < job.expires {
                let _ = job.reply.send(apply(state, job.request));
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = UnixStream::connect(&self.socket);
        let _ = fs::remove_file(&self.socket);
    }
}

fn serve(
    mut stream: UnixStream,
    jobs: &crossbeam_channel::Sender<Job>,
    ctx: &egui::Context,
) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut line = Vec::new();
    BufReader::new(&stream)
        .take(MAX_REQUEST + 1)
        .read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(());
    }
    let result = if line.len() as u64 > MAX_REQUEST {
        Err("Request exceeds 64 KiB".into())
    } else {
        serde_json::from_slice(&line)
            .map_err(|err| err.to_string())
            .and_then(|request| {
                let (reply, response) = crossbeam_channel::bounded(1);
                jobs.try_send(Job {
                    request,
                    reply,
                    expires: crate::time::Instant::now() + TIMEOUT,
                })
                .map_err(|_| "Tab bar is unavailable".to_owned())?;
                ctx.request_repaint();
                response
                    .recv_timeout(TIMEOUT)
                    .map_err(|_| "Tab bar did not respond".to_owned())?
            })
    };
    let response = match result {
        Ok(layout) => layout,
        Err(error) => json!({ "error": error }),
    };
    serde_json::to_writer(&mut stream, &response)?;
    Ok(())
}

fn connect(instance: Option<u32>) -> io::Result<UnixStream> {
    let dir = socket_dir()?;
    if let Some(pid) = instance {
        return UnixStream::connect(dir.join(format!("{pid}.sock")));
    }
    let mut instances = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".sock"))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if let Ok(stream) = UnixStream::connect(entry.path()) {
            instances.push((pid, stream));
        }
    }
    if instances.len() == 1 {
        return Ok(instances.remove(0).1);
    }
    let mut pids: Vec<_> = instances.iter().map(|(pid, _)| *pid).collect();
    pids.sort_unstable();
    Err(io::Error::other(if pids.is_empty() {
        "No running hexu-ui desktop instance found".to_owned()
    } else {
        format!("Multiple hexu-ui instances are running. Use --instance with one of {pids:?}")
    }))
}

/// Installs every bundled skill it can. The error names each file it could not install.
pub fn install_skills(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    let mut errors = Vec::new();
    for (file, content) in crate::skills::SKILL_FILES {
        match install_skill_file(&root.join(file), content) {
            Ok(()) => paths.push(root.join(file)),
            Err(error) => errors.push(format!("{file}: {error}")),
        }
    }
    if errors.is_empty() {
        Ok(paths)
    } else {
        Err(errors.join(". "))
    }
}

fn install_skill_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let existed_before = fs::symlink_metadata(path).is_ok();
    if let Ok(md) = fs::symlink_metadata(path)
        && md.file_type().is_symlink()
        && !path.exists()
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is a broken symlink", path.display()),
        ));
    }
    let created_dir = path.parent().is_some_and(|dir| !dir.exists());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if !existed_before {
        // The name appears with the whole content. A hard link, unlike a rename, replaces nothing.
        let temporary = match crate::session::write_beside(path, content, 0o644) {
            Ok(temp) => temp,
            Err(err) => {
                if created_dir && let Some(dir) = path.parent() {
                    let _ = fs::remove_dir(dir);
                }
                return Err(err);
            }
        };
        let mut linked = fs::hard_link(&temporary, path);
        if linked.as_ref().is_err_and(|error| {
            error.kind() != io::ErrorKind::AlreadyExists && fs::symlink_metadata(path).is_err()
        }) {
            // Filesystem without hard links: only rename if target is still absent.
            linked = fs::rename(&temporary, path);
        }
        let _ = fs::remove_file(&temporary);
        match linked {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                if created_dir && let Some(dir) = path.parent() {
                    let _ = fs::remove_dir(dir);
                }
                return Err(error);
            }
            _ => {}
        }
    }
    if fs::read(path)? != content {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already contains a different skill", path.display()),
        ));
    }
    Ok(())
}

pub fn install_local_skills() -> Result<(), String> {
    let home = std::env::home_dir().ok_or("Could not find the local home directory")?;
    let errors: Vec<_> = [".agents/skills", ".claude/skills", ".gemini/config/skills"]
        .into_iter()
        .filter_map(|root| {
            install_skills(&home.join(root))
                .err()
                .map(|error| format!("{root}: {error}"))
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(". "))
    }
}

pub fn cli(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (instance, request) = match args {
        [flag] if flag == "--help" => {
            println!(
                "Usage: hexu-ui tabbar [--instance PID] '<JSON request>'\n       hexu-ui tabbar install-skill SKILLS_DIR"
            );
            return Ok(());
        }
        [command, dir] if command == "install-skill" => {
            for path in install_skills(Path::new(dir))? {
                println!("{}", path.display());
            }
            return Ok(());
        }
        [request] => (None, request),
        [flag, pid, request] if flag == "--instance" => (Some(pid.parse::<u32>()?), request),
        _ => return Err("See hexu-ui tabbar --help".into()),
    };
    let request: Value = serde_json::from_str(request)?;
    let bytes = serde_json::to_vec(&request)?;
    if bytes.len() as u64 >= MAX_REQUEST {
        return Err("Request exceeds 64 KiB".into());
    }
    let mut stream = connect(instance)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_read_timeout(Some(TIMEOUT + Duration::from_secs(1)))?;
    stream.write_all(&bytes)?;
    stream.write_all(b"\n")?;
    let response: Value = serde_json::from_reader(stream)?;
    if let Some(error) = response.get("error").and_then(Value::as_str) {
        return Err(error.to_owned().into());
    }
    println!("{}", serde_json::to_string_pretty(&response)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::AppConfig, protocol::AgentSnapshot, state::AgentEntry, theme::ThemeKind};

    #[test]
    fn installs_every_bundled_file_and_keeps_changed_ones() {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
        let mut sources = Vec::new();
        let mut dirs = vec![bundled.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    sources.push(path.strip_prefix(&bundled).unwrap().to_owned());
                }
            }
        }
        let root = std::env::temp_dir().join(format!("hexu-ui-skills-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        for _ in 0..2 {
            let mut installed = install_skills(&root).unwrap();
            installed.sort();
            let mut expected: Vec<_> = sources.iter().map(|file| root.join(file)).collect();
            expected.sort();
            assert_eq!(installed, expected);
        }
        for file in &sources {
            assert_eq!(
                fs::read(root.join(file)).unwrap(),
                fs::read(bundled.join(file)).unwrap()
            );
        }
        assert_eq!(fs::read_dir(root.join("hexu-ui-tabbar")).unwrap().count(), 1, "no draft stays");

        fs::write(root.join("hexu-ui-tabbar/SKILL.md"), "mine").unwrap();
        fs::remove_dir_all(root.join("hexu-tidy")).unwrap();
        let error = install_skills(&root).unwrap_err();
        assert!(error.contains("hexu-ui-tabbar/SKILL.md") && !error.contains("hexu-tidy"));
        assert_eq!(fs::read(root.join("hexu-ui-tabbar/SKILL.md")).unwrap(), b"mine");
        assert!(root.join("hexu-tidy/scripts/tidy.ts").is_file());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn listing_keeps_tab_order_and_first_membership_without_per_tab_scans() {
        use crate::tabs_layout::{MEMBERSHIP_SCANS, TabGroup};

        let mut state = AppState::new(
            String::new(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        state.open_tabs = (0..512).map(|i| format!("tab-{i}")).collect();
        state.open_tabs.push("tab-1".into());
        for i in 0..512 {
            state.tab_groups.groups.push(TabGroup {
                id: format!("g-{i}"),
                name: String::new(),
                color: TabGroupColor::default(),
                collapsed: false,
                members: vec![format!("tab-{i}")],
            });
        }
        let groups = &mut state.tab_groups.groups;
        groups[0].members = vec!["elsewhere".into(), "tab-1".into(), "tab-1".into()];
        groups[2].members = vec!["elsewhere".into()];
        state.tab_groups.toggle_pin("tab-1");

        MEMBERSHIP_SCANS.set(0);
        let reply = apply(&mut state, Request::List).unwrap();
        assert_eq!(MEMBERSHIP_SCANS.get(), 0);
        assert_eq!(reply["groups"].as_array().unwrap().len(), 511);
        assert_eq!(reply["groups"][0]["members"], json!(["elsewhere", "tab-1", "tab-1"]));
        assert_eq!(reply["groups"][1]["id"], "g-1");
        assert_eq!(reply["groups"][2]["id"], "g-3");
        let tabs = reply["tabs"].as_array().unwrap();
        assert_eq!(tabs.len(), 513);
        assert_eq!(tabs[0]["group"], Value::Null);
        assert_eq!(tabs[1], json!({"id":"tab-1","title":null,"pinned":true,"group":"g-0"}));
        assert_eq!(tabs[512], tabs[1]);
        assert_eq!(tabs[511]["group"], "g-511");

        let add = Request::Add { group: "g-1".into(), tabs: vec!["tab-0".into(), "tab-1".into()] };
        assert_eq!(apply(&mut state, add).unwrap_err(), "Tab tab-1 is pinned");
        assert_eq!(apply(&mut state, Request::List).unwrap(), reply);
        let remove = Request::Remove { tabs: vec!["tab-1".into()] };
        let updated = apply(&mut state, remove).unwrap();
        assert_eq!(updated["tabs"][1]["group"], Value::Null);
        assert_eq!(updated["tabs"][1]["pinned"], true);
        assert_eq!(updated["groups"][0]["id"], "g-3");
    }

    #[test]
    fn commands_validate_all_tabs_and_update_the_live_layout() {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        for id in ["a", "b"] {
            let snapshot = AgentSnapshot {
                id: id.into(),
                ..Default::default()
            };
            state
                .agents
                .insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
            state.select_agent(id.into());
        }
        let mut run = |json| apply(&mut state, serde_json::from_str(json).unwrap());

        assert!(run(r#"{"action":"create","tabs":["a","missing"]}"#).is_err());
        assert_eq!(run(r#"{"action":"list"}"#).unwrap()["groups"], json!([]));
        let layout = run(r#"{"action":"create","tabs":["a","b"],"color":"purple"}"#).unwrap();
        assert_eq!(layout["groups"][0]["color"], "purple");
        assert_eq!(layout["groups"][0]["members"], json!(["a", "b"]));

        let update = r#"{"action":"update","group":"grp-1","name":"Review","color":"rose","collapsed":true}"#;
        for _ in 0..2 {
            let layout = run(update).unwrap();
            assert_eq!(layout["groups"][0]["name"], "Review");
            assert_eq!(layout["groups"][0]["color"], "rose");
            assert_eq!(layout["groups"][0]["collapsed"], true);
        }
        let layout = run(r#"{"action":"ungroup","group":"grp-1"}"#).unwrap();
        assert_eq!(layout["groups"], json!([]));
        assert_eq!(layout["tabs"].as_array().unwrap().len(), 2);
    }
}
