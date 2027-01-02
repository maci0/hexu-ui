//! Private, line-delimited IPC for the native Shared Board plugin.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
};

pub(crate) struct UiCommand {
    pub workspace: String,
    pub project: Option<String>,
    pub id: String,
    pub action: &'static str,
    pub args: Value,
}

impl UiCommand {
    fn request(&self) -> Value {
        let mut msg = self.args.clone();
        msg["action"] = json!(self.action);
        msg["workspace"] = json!(self.workspace);
        msg["project"] = json!(self.project);
        msg["id"] = json!(self.id);
        msg
    }
}

pub(crate) type DaemonEvent = Result<Value, String>;
pub(crate) struct Plugin {
    pub send: SyncSender<UiCommand>,
    pub events: Receiver<DaemonEvent>,
}
fn helper() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("HEXU_SHARED_BOARD_BIN") {
        let path = PathBuf::from(path);
        return path
            .is_absolute()
            .then_some(path)
            .ok_or("Choose an absolute Shared Board helper path.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("Missing executable directory")?;
    let name = format!("hexu-shared-board{}", std::env::consts::EXE_SUFFIX);
    [
        dir.join(&name),
        dir.join("plugin-runtime/prebuilt").join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or("Install the native Shared Board helper or set HEXU_SHARED_BOARD_BIN.".into())
}
impl Plugin {
    pub fn start(ctx: egui::Context) -> Self {
        let (send, rx) = mpsc::sync_channel::<UiCommand>(1);
        let (tx, events) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let run = || -> Result<(), String> {
                let dir = crate::places::paseo_home()
                    .ok_or("No data directory")?
                    .join("native/shared-board");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let lock =
                    std::fs::File::create(dir.join("owner.lock")).map_err(|e| e.to_string())?;
                lock.try_lock()
                    .map_err(|_| "Shared Board is open in another window.")?;
                let mut child = Command::new(helper()?)
                    .arg(dir)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| e.to_string())?;
                let mut input = child.stdin.take().unwrap();
                let mut output = BufReader::new(child.stdout.take().unwrap());
                let mut line = String::new();
                for cmd in rx {
                    line.clear();
                    if writeln!(input, "{}", cmd.request()).is_err()
                        || !matches!(output.read_line(&mut line),Ok(n) if n>0)
                    {
                        break;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        break;
                    };
                    let event = match value["error"].as_str() {
                        Some(e) => Err(e.to_owned()),
                        None => Ok(value),
                    };
                    if tx.send(event).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
                drop(input);
                let _ = child.kill();
                let _ = child.wait();
                Err("Shared Board helper disconnected. Reopen the panel to retry.".into())
            };
            if let Err(error) = run() {
                let _ = tx.send(Err(error));
                ctx.request_repaint();
            }
        });
        Self { send, events }
    }
}

#[test]
fn native_board_scope_is_owned_by_host() {
    let cmd = UiCommand {
        workspace: "a".into(),
        project: None,
        id: "board".into(),
        action: "list",
        args: json!({"workspace":"wrong","action":"host"}),
    };
    assert_eq!(
        cmd.request(),
        json!({"workspace":"a","project":null,"id":"board","action":"list"})
    );
}
