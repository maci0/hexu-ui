use crate::clipboard::{PastedImage, pasted_image_from_encoded_bytes};
use crate::connection::navigation_catalog;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::toast::Toast;
use hexu_navigation_api::PhonePane;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

static REQUEST: Mutex<Option<Request>> = Mutex::new(None);
static PENDING: AtomicBool = AtomicBool::new(false);

struct Request {
    target: Target,
    accepting: bool,
    image: Option<Option<PastedImage>>,
}

struct Target {
    server: String,
    composer: Composer,
}

enum Composer {
    Chat(String),
    NewWorkspace {
        workspace: Option<String>,
        project: Option<String>,
        cwd: String,
    },
}

impl Target {
    fn capture(state: &AppState) -> Option<Self> {
        let server = server(state)?.to_owned();
        let composer = match state.active_view {
            ActiveView::Conversation => Composer::Chat(state.selected_agent_id.clone()?),
            ActiveView::NewWorkspace if !state.creating => Composer::NewWorkspace {
                workspace: state.new_workspace.workspace_id.clone(),
                project: state.new_workspace.project_id.clone(),
                cwd: state.new_workspace.cwd.clone(),
            },
            _ => return None,
        };
        Some(Self { server, composer })
    }

    fn matches(&self, state: &AppState) -> bool {
        if server(state) != Some(self.server.as_str()) {
            return false;
        }
        match (&self.composer, state.active_view) {
            (Composer::Chat(agent), ActiveView::Conversation) => {
                state.selected_agent_id.as_ref() == Some(agent)
            }
            (
                Composer::NewWorkspace {
                    workspace,
                    project,
                    cwd,
                },
                ActiveView::NewWorkspace,
            ) => {
                !state.creating
                    && state.new_workspace.workspace_id == *workspace
                    && state.new_workspace.project_id == *project
                    && state.new_workspace.cwd == *cwd
            }
            _ => false,
        }
    }
}

fn server(state: &AppState) -> Option<&str> {
    let ConnectionState::Connected(info) = &state.connection else {
        return None;
    };
    Some(if info.server_id.is_empty() {
        &state.daemon_url
    } else {
        &info.server_id
    })
}

pub(crate) fn request(state: &mut AppState) {
    if PENDING.load(Ordering::Acquire) {
        return;
    }
    let Some(target) = Target::capture(state) else {
        return;
    };
    {
        *REQUEST.lock().unwrap() = Some(Request {
            target,
            accepting: true,
            image: None,
        });
        PENDING.store(true, Ordering::Release);
    }
    if !super::host().is_some_and(|host| host.request_clipboard_image()) {
        discard();
        no_image(state);
    }
}

/// Called once on the Android clipboard worker. Decoding stays off the render thread.
pub fn clipboard_image_ready(bytes: Option<Vec<u8>>) {
    let accepting = REQUEST
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|request| request.accepting);
    let image = if accepting {
        bytes.and_then(|bytes| pasted_image_from_encoded_bytes(0, bytes, true))
    } else {
        None
    };
    {
        let mut slot = REQUEST.lock().unwrap();
        let Some(request) = slot.as_mut() else { return };
        request.image = Some(image);
    }
    crate::mobile::repaint();
}

pub(crate) fn apply(state: &mut AppState) {
    if !PENDING.load(Ordering::Acquire) {
        return;
    }
    let catalog = navigation_catalog().expect("workspace navigation mounted before rendering");
    let mut slot = REQUEST.lock().unwrap();
    let Some(request) = slot.as_mut() else { return };
    let same_target = request.target.matches(state);
    request.accepting &= same_target
        && catalog.phone_pane(
            state.show_left_sidebar,
            state.show_right_explorer && !state.focus_mode,
        ) == PhonePane::Active;
    let Some(image) = request.image.take() else {
        return;
    };
    let accepted = catalog.accept_paste(true, same_target, request.accepting);
    *slot = None;
    PENDING.store(false, Ordering::Release);
    drop(slot);
    if !accepted {
        return;
    }
    if let Some(mut image) = image {
        image.id = state.next_pasted_image_id;
        image.uri = format!("bytes://paseo-pasted-img-{}.png", image.id);
        state.paste_images([image]);
        state.changes.pane(crate::pane::Pane::Composer);
    } else {
        no_image(state);
    }
}

pub(super) fn discard() {
    *REQUEST.lock().unwrap() = None;
    PENDING.store(false, Ordering::Release);
}

fn no_image(state: &mut AppState) {
    state.show_toast(Toast::warning("There is no image on the clipboard"));
}
