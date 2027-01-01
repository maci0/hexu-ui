#[cfg(test)]
mod tests;

use super::{ActiveView, AppState};
use crate::client::UiCommand;
use crate::clipboard::PastedImage;
use crate::display::plural;
use crate::protocol::UploadedImage;
use crate::toast::Toast;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

const NO_UPLOADS: &str = "The daemon of this host takes no files";
const REMOTE_SIDEBAR_DROP_WARNING: &str =
    "Local folders can only create workspaces on the local host";
const NOT_CONNECTED_SIDEBAR_DROP: &str = "Not connected to the daemon";

/// Trim trailing separators while keeping absolute drive roots and the POSIX root.
pub(crate) fn normalize_dir_str(path: &str) -> &str {
    let windows = cfg!(windows) || has_windows_root(path);
    let trimmed = path.trim_end_matches(|c| c == '/' || (windows && c == '\\'));
    if trimmed.is_empty() && !path.is_empty() {
        &path[..1]
    } else if is_drive_prefix(trimmed) && path.len() > trimmed.len() {
        &path[..3]
    } else {
        trimmed
    }
}

fn is_drive_prefix(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic())
}

fn has_windows_root(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        || path.starts_with(r"\\")
}

pub(crate) fn same_directory(a: &str, b: &str) -> bool {
    let a = normalize_dir_str(a);
    let b = normalize_dir_str(b);
    let slash = |byte| if byte == b'\\' { b'/' } else { byte };
    a == b
        || ((has_windows_root(a) || has_windows_root(b))
            && a.bytes().map(slash).eq(b.bytes().map(slash)))
}

pub(crate) fn normalize_dropped_dir_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    normalize_dir_str(&raw).to_owned()
}

#[derive(Clone, Debug)]
pub struct UserImage {
    pub id: String,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
    pub path: String,
    /// In-memory bytes kept from local paste/drop so the preview works immediately.
    pub bytes: Option<Arc<[u8]>>,
    /// Known pixel dimensions when pasted/dropped locally.
    pub width: u32,
    pub height: u32,
    /// `bytes://` URI when `bytes` is present, or `file://` URI for local paths.
    pub uri: String,
}

impl UserImage {
    pub fn from_pasted(img: &PastedImage) -> Self {
        Self {
            id: format!("pasted-{}", img.id),
            file_name: "image.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size: img.png_bytes.len() as u64,
            path: String::new(),
            bytes: Some(Arc::clone(&img.png_bytes)),
            width: img.width,
            height: img.height,
            uri: img.uri.clone(),
        }
    }

    pub fn from_uploaded(img: UploadedImage) -> Self {
        let uri = if img.path.is_empty() {
            String::new()
        } else {
            crate::media::resolve_image_uri(&img.path, None)
        };
        Self {
            id: img.id,
            file_name: img.file_name,
            mime_type: img.mime_type,
            size: img.size,
            path: img.path,
            bytes: None,
            width: 0,
            height: 0,
            uri,
        }
    }

    pub fn display_name(&self) -> &str {
        if !self.file_name.is_empty() {
            return &self.file_name;
        }
        if !self.path.is_empty()
            && let Some(name) = std::path::Path::new(&self.path)
                .file_name()
                .and_then(|n| n.to_str())
            && !name.is_empty()
        {
            return name;
        }
        "image"
    }

    fn extension_hint(&self) -> &str {
        if let Some(ext) = std::path::Path::new(self.display_name())
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
        {
            return ext;
        }
        match self.mime_type.as_str() {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "image/svg+xml" => "svg",
            _ => "png",
        }
    }

    /// Returns a loadable `(uri, bytes)` pair for `egui::Image` and the lightbox.
    pub fn load_source(
        &self,
        remote: Option<&Arc<[u8]>>,
    ) -> Option<(String, Option<Arc<[u8]>>)> {
        if let Some(bytes) = &self.bytes {
            let uri = if self.uri.starts_with("bytes://") {
                self.uri.clone()
            } else {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                self.id.hash(&mut h);
                self.path.hash(&mut h);
                format!("bytes://hexu-user-img-{:016x}.{}", h.finish(), self.extension_hint())
            };
            return Some((uri, Some(Arc::clone(bytes))));
        }
        if let Some(bytes) = remote {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.id.hash(&mut h);
            self.path.hash(&mut h);
            let uri = format!(
                "bytes://hexu-remote-img-{:016x}.{}",
                h.finish(),
                self.extension_hint()
            );
            return Some((uri, Some(Arc::clone(bytes))));
        }
        None
    }
}

/// Keeps local bytes/dimensions or previously loaded image entries when an echo/reload has less metadata.
pub(super) fn merge_user_images(incoming: &mut Vec<UserImage>, existing: &[UserImage]) {
    if existing.is_empty() {
        return;
    }
    if incoming.is_empty() {
        *incoming = existing.to_vec();
        return;
    }
    let same_len = incoming.len() == existing.len();
    for (idx, inc) in incoming.iter_mut().enumerate() {
        let matched = if !inc.id.is_empty() {
            existing.iter().find(|old| old.id == inc.id)
        } else {
            None
        }
        .or_else(|| same_len.then(|| &existing[idx]));
        let Some(old) = matched else {
            continue;
        };
        if inc.path.is_empty() && !old.path.is_empty() {
            inc.path.clone_from(&old.path);
            if inc.uri.is_empty() {
                inc.uri = crate::media::resolve_image_uri(&inc.path, None);
            }
        }
        if inc.file_name.is_empty() && !old.file_name.is_empty() {
            inc.file_name.clone_from(&old.file_name);
        }
        if inc.mime_type.is_empty() && !old.mime_type.is_empty() {
            inc.mime_type.clone_from(&old.mime_type);
        }
        if inc.size == 0 && old.size > 0 {
            inc.size = old.size;
        }
        if inc.width == 0 && old.width > 0 {
            inc.width = old.width;
            inc.height = old.height;
        }
        if inc.bytes.is_none() && old.bytes.is_some() {
            inc.bytes.clone_from(&old.bytes);
            if old.uri.starts_with("bytes://") {
                inc.uri.clone_from(&old.uri);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum RemoteImageState {
    Pending,
    Loaded(Arc<[u8]>, u64),
    Failed(String),
}

impl AppState {
    pub fn request_remote_image(&mut self, path: &str) {
        if path.is_empty() || self.remote_images.contains_key(path) {
            return;
        }
        // Each image request can return up to 16 MiB. Completion wakes waiting rows.
        if self.remote_images.values().filter(|s| matches!(s, RemoteImageState::Pending)).count() >= 8 {
            return;
        }
        if self.remote_images.len() >= 128 {
            let Some(key) = self.remote_images.iter()
                .filter(|(_, state)| !matches!(state, RemoteImageState::Pending))
                .min_by_key(|(_, state)| match state {
                    RemoteImageState::Loaded(_, revision) => *revision,
                    _ => 0,
                })
                .map(|(key, _)| key.clone())
            else {
                return;
            };
            self.remote_images.remove(&key);
        }
        self.remote_images
            .insert(path.to_owned(), RemoteImageState::Pending);
        self.send_cmd(UiCommand::FetchUploadedImage {
            path: path.to_owned(),
        });
    }

    pub fn paste_images(&mut self, images: impl IntoIterator<Item = PastedImage>) {
        let target = match self.active_view {
            ActiveView::NewWorkspace if !self.creating => &mut self.new_workspace_images,
            ActiveView::Conversation if self.selected_agent_id.is_some() => &mut self.pasted_images,
            ActiveView::BugReports if self.bug_reports.form.open => {
                for image in images {
                    self.bug_reports.form.pictures.push(image);
                    self.next_pasted_image_id += 1;
                }
                return;
            }
            _ => return,
        };
        for image in images {
            target.push(image);
            self.next_pasted_image_id += 1;
            self.focus_composer = true;
        }
    }

    /// Attaches raw image bytes (PNG/JPEG/WebP/GIF) as a composer thumbnail chip.
    pub fn attach_image_bytes(&mut self, raw: Vec<u8>, is_png: bool) -> bool {
        use base64::Engine as _;
        let (w, h, png_vec) = if is_png {
            let dims = image::load_from_memory(&raw)
                .map(|im| (im.width(), im.height()))
                .unwrap_or((0, 0));
            (dims.0, dims.1, raw)
        } else if let Ok(dyn_im) = image::load_from_memory(&raw) {
            let mut buf = Vec::new();
            if dyn_im
                .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .is_ok()
            {
                (dyn_im.width(), dyn_im.height(), buf)
            } else {
                return false;
            }
        } else {
            return false;
        };
        let id = self.next_pasted_image_id;
        self.next_pasted_image_id += 1;
        let base64_png = base64::engine::general_purpose::STANDARD.encode(&png_vec);
        let uri = format!("bytes://hexu-dropped-img-{id}.png");
        let target = if self.active_view == ActiveView::NewWorkspace && !self.creating {
            &mut self.new_workspace_images
        } else if self.active_view == ActiveView::BugReports && self.bug_reports.form.open {
            &mut self.bug_reports.form.pictures
        } else {
            &mut self.pasted_images
        };
        target.push(PastedImage {
            id,
            width: w,
            height: h,
            png_bytes: Arc::from(png_vec),
            base64_png,
            uri,
        });
        true
    }

    /// What a toast says while files go to another host: how far the only one is, or how many are left.
    pub(super) fn upload_toast(&self, file_name: &str, share: Option<f32>) -> Toast {
        match (self.active_uploads.len(), share) {
            (left @ 2.., _) => Toast::working(format!("Uploading {}", plural(left, "file"))),
            (_, Some(share)) => Toast::working(format!("Uploading {file_name}")).share(share),
            _ => Toast::working(format!("Uploading {file_name}")),
        }
    }

    /// Says that a file arrived, or how many are left.
    pub(super) fn show_uploaded(&mut self, file_name: &str) {
        self.show_toast(match self.active_uploads.values().next() {
            Some(left) => self.upload_toast(left, None),
            None => Toast::done(format!("Uploaded {file_name}")),
        });
    }

    fn enqueue_remote_upload(
        &mut self,
        target: crate::client::UploadTarget,
        source: crate::client::UploadSource,
        display_name: String,
    ) {
        let upload_id = self.next_upload_id;
        self.next_upload_id += 1;
        self.active_uploads.insert(upload_id, display_name);
        self.send_cmd(UiCommand::UploadFile {
            upload_id,
            target,
            source,
        });
    }

    /// Handles a clipboard paste targeted at an active terminal (text, copied files, or images).
    pub fn handle_terminal_paste(
        &mut self,
        terminal_id: String,
        paste: crate::clipboard::ClipboardTerminalPaste,
    ) {
        match paste {
            crate::clipboard::ClipboardTerminalPaste::Text(text) => {
                self.paste_text_into_terminal(&terminal_id, &text);
            }
            crate::clipboard::ClipboardTerminalPaste::Files(paths) => {
                self.handle_dropped_paths_for_target(&paths, Some(terminal_id));
            }
            crate::clipboard::ClipboardTerminalPaste::Image(img) => {
                if !self.is_remote_host() {
                    self.show_toast(Toast::warning("A local terminal takes no images").detail("Paste the image into the message box"));
                    return;
                }
                if !self.features().uploaded_image_attachments {
                    self.show_toast(Toast::warning(NO_UPLOADS));
                    return;
                }
                let file_name = format!("clipboard-{}.png", img.id);
                self.enqueue_remote_upload(
                    crate::client::UploadTarget::Terminal { terminal_id },
                    crate::client::UploadSource::Bytes {
                        file_name: file_name.clone(),
                        mime_type: "image/png".to_owned(),
                        bytes: img.png_bytes,
                    },
                    file_name.clone(),
                );
                self.show_toast(self.upload_toast(&file_name, None));
            }
        }
    }

    /// Handles dropped image bytes (Wayland DnD or `Event::PasteImage`), routing to a remote
    /// terminal upload when targeted at a remote terminal or attaching to the composer otherwise.
    pub fn handle_dropped_image_bytes_for_target(
        &mut self,
        bytes: Vec<u8>,
        is_png: bool,
        terminal_target: Option<String>,
    ) {
        if let Some(terminal_id) = terminal_target {
            if !self.is_remote_host() {
                self.show_toast(Toast::warning("A local terminal takes no images").detail("Drop the image on the message box"));
                return;
            }
            if !self.features().uploaded_image_attachments {
                self.show_toast(Toast::warning(NO_UPLOADS));
                return;
            }
            let ext = if is_png { "png" } else { "bin" };
            let mime = if is_png {
                "image/png"
            } else {
                "application/octet-stream"
            };
            let file_name = format!("dropped-{}.{ext}", self.next_upload_id);
            self.enqueue_remote_upload(
                crate::client::UploadTarget::Terminal { terminal_id },
                crate::client::UploadSource::Bytes {
                    file_name: file_name.clone(),
                    mime_type: mime.to_owned(),
                    bytes: Arc::from(bytes),
                },
                file_name.clone(),
            );
            self.show_toast(self.upload_toast(&file_name, None));
            return;
        }

        let in_new_workspace = self.active_view == ActiveView::NewWorkspace && !self.creating;
        if self.attach_image_bytes(bytes, is_png) {
            if !in_new_workspace {
                self.active_view = ActiveView::Conversation;
            }
            self.focus_composer = true;
            self.show_toast(Toast::done("Attached 1 image"));
        }
    }

    pub(super) fn insert_composer_path(
        &mut self,
        path: &std::path::Path,
        in_new_workspace: bool,
    ) -> bool {
        let agent = self
            .selected_agent_id
            .as_ref()
            .and_then(|id| self.agents.get(id))
            .filter(|_| !in_new_workspace);
        // An agent knows the files of its own folder by a shorter path.
        let home = agent
            .map(|agent| agent.snapshot.cwd.clone())
            .filter(|cwd| !cwd.is_empty());
        let within = home.as_ref().and_then(|home| path.strip_prefix(home).ok());
        let s = within
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(path)
            .to_string_lossy();
        if s.is_empty() {
            return false;
        }
        let text = if in_new_workspace {
            &mut self.new_workspace.prompt
        } else {
            &mut self.composer_text
        };
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push('@');
        text.push_str(&s);
        text.push(' ');
        true
    }

    /// Handles dropped files (images -> thumbnail chips; other files -> `@path`, or remote upload
    /// when connected to a remote host).
    pub fn handle_dropped_paths(&mut self, paths: &[std::path::PathBuf]) {
        self.handle_dropped_paths_for_target(paths, None);
    }

    /// Handles dropped or pasted local file paths with an optional active terminal target.
    pub fn handle_dropped_paths_for_target(
        &mut self,
        paths: &[std::path::PathBuf],
        terminal_target: Option<String>,
    ) {
        if paths.is_empty() {
            return;
        }

        if let Some(terminal_id) = terminal_target {
            if !self.is_remote_host() {
                let raw: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !raw.is_empty() {
                    let escaped = crate::clipboard::shell_escape_paths(&raw);
                    self.paste_text_into_terminal(&terminal_id, &escaped);
                    self.show_toast(Toast::done(format!("Inserted {} into the terminal", plural(raw.len(), "path"))));
                }
                return;
            }
            if !self.features().uploaded_image_attachments {
                self.show_toast(Toast::warning(NO_UPLOADS));
                return;
            }
            let first_name = paths
                .first()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_owned();
            for path in paths {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_owned();
                self.enqueue_remote_upload(
                    crate::client::UploadTarget::Terminal {
                        terminal_id: terminal_id.clone(),
                    },
                    crate::client::UploadSource::Path(path.clone()),
                    name,
                );
            }
            self.show_toast(self.upload_toast(&first_name, None));
            return;
        }

        let in_new_workspace = self.active_view == ActiveView::NewWorkspace && !self.creating;
        let in_report = self.active_view == ActiveView::BugReports && self.bug_reports.form.open;
        let remote = self.is_remote_host();

        let mut image_paths = Vec::new();
        let mut other_paths = Vec::new();
        for path in paths {
            if crate::clipboard::is_image_path(path) {
                image_paths.push(path.clone());
            } else {
                other_paths.push(path.clone());
            }
        }

        let mut attached_imgs = 0usize;
        let mut attached_paths = 0usize;
        let mut queued_uploads = 0usize;
        let mut first_upload_name = None;

        if !image_paths.is_empty() {
            if self.client.is_some() {
                // Keep all local filesystem I/O off the UI thread.
                self.send_cmd(UiCommand::ReadDroppedLocalImages {
                    paths: image_paths,
                    in_new_workspace,
                    in_report,
                });
            } else {
                for path in &image_paths {
                    let is_png = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
                    if let Ok(raw) = std::fs::read(path)
                        && self.attach_image_bytes(raw, is_png)
                    {
                        attached_imgs += 1;
                    } else if !in_report && self.insert_composer_path(path, in_new_workspace) {
                        attached_paths += 1;
                    }
                }
            }
        }

        if in_report {
            if !other_paths.is_empty() {
                self.show_toast(Toast::warning("A bug report takes only pictures"));
            }
            return;
        }

        if !other_paths.is_empty() {
            if remote {
                if !self.features().uploaded_image_attachments {
                    self.show_toast(Toast::warning(NO_UPLOADS));
                } else {
                    for path in &other_paths {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file")
                            .to_owned();
                        if first_upload_name.is_none() {
                            first_upload_name = Some(name.clone());
                        }
                        self.enqueue_remote_upload(
                            crate::client::UploadTarget::Composer { in_new_workspace },
                            crate::client::UploadSource::Path(path.clone()),
                            name,
                        );
                        queued_uploads += 1;
                    }
                }
            } else {
                for path in &other_paths {
                    if self.insert_composer_path(path, in_new_workspace) {
                        attached_paths += 1;
                    }
                }
            }
        }

        if attached_imgs > 0 || attached_paths > 0 {
            if !in_new_workspace {
                self.active_view = ActiveView::Conversation;
            }
            self.focus_composer = true;
            self.cursor_to_end |= attached_paths > 0;
            let images = plural(attached_imgs, "image");
            let files = plural(attached_paths, "file");
            self.show_toast(Toast::done(match (attached_imgs, attached_paths) {
                (_, 0) => format!("Attached {images}"),
                (0, _) => format!("Attached {files}"),
                _ => format!("Attached {images} and {files}"),
            }));
        } else if queued_uploads > 0 {
            self.show_toast(self.upload_toast(first_upload_name.as_deref().unwrap_or("file"), None));
        }
    }

    /// Current pointer position during an OS drag-and-drop operation.
    pub(crate) fn dnd_pointer_pos(&self, ctx: &egui::Context) -> Option<egui::Pos2> {
        self.wayland_dnd_pos.or_else(|| self.desktop_drag_pos.get(ctx))
    }

    /// Whether `pos` falls inside the visible workspaces sidebar drop zone.
    pub(crate) fn is_pos_in_sidebar_drop(&self, pos: Option<egui::Pos2>) -> bool {
        match (self.sidebar_drop_rect, pos) {
            (Some(rect), Some(pos)) => rect.contains(pos),
            _ => false,
        }
    }

    /// Handles OS file paths dropped onto the workspaces sidebar.
    pub(crate) fn handle_sidebar_dropped_paths(&mut self, paths: &[std::path::PathBuf]) {
        if paths.is_empty() {
            return;
        }
        if self.is_remote_host() {
            self.show_toast(Toast::warning(REMOTE_SIDEBAR_DROP_WARNING));
            return;
        }
        if !matches!(self.connection, super::ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning(NOT_CONNECTED_SIDEBAR_DROP));
            return;
        }
        if self.client.is_some() {
            // Keep all local filesystem inspection off the UI thread.
            self.send_cmd(UiCommand::InspectDroppedSidebarFolders {
                paths: paths.to_vec(),
            });
        } else {
            #[cfg(test)]
            self.handle_sidebar_dropped_directories(
                paths.iter().filter(|path| path.is_dir()).cloned().collect(),
            );
            #[cfg(not(test))]
            self.show_toast(Toast::warning(NOT_CONNECTED_SIDEBAR_DROP));
        }
    }

    /// Queues confirmed directory paths dropped onto the workspaces sidebar for confirmation.
    pub(crate) fn handle_sidebar_dropped_directories(
        &mut self,
        directories: Vec<std::path::PathBuf>,
    ) {
        if directories.is_empty() {
            self.show_toast(Toast::warning("Drop a folder to create a workspace"));
            return;
        }
        let mut added = false;
        for dir in directories {
            let norm = normalize_dropped_dir_path(&dir);
            let already_queued = self
                .drop_workspace_confirm
                .iter()
                .any(|existing| normalize_dropped_dir_path(existing) == norm);
            if !already_queued {
                self.drop_workspace_confirm
                    .push_back(std::path::PathBuf::from(norm));
                added = true;
            }
        }
        if added {
            self.changes.everything();
        }
    }

    /// Sends a workspace creation request for a folder confirmed from sidebar drag-and-drop.
    pub(crate) fn create_workspace_from_dropped_folder(&mut self, path: std::path::PathBuf) {
        if self.is_remote_host() {
            self.show_toast(Toast::warning(REMOTE_SIDEBAR_DROP_WARNING));
            return;
        }
        if !matches!(self.connection, super::ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning(NOT_CONNECTED_SIDEBAR_DROP));
            return;
        }
        let dir = normalize_dropped_dir_path(&path);
        let project_id = self
            .project_by_root
            .get(dir.as_str())
            .or_else(|| {
                self.project_by_root.iter().filter_map(|(root, id)| {
                    // The index trims forward slashes, including from a drive root.
                    let root = self.projects.get(id).map_or(root.as_str(), |project| {
                        project.project_root_path.as_str()
                    });
                    same_directory(root, &dir).then_some(id)
                }).min()
            })
            .cloned();
        let command = UiCommand::CreateWorkspace(crate::protocol::CreateWorkspaceParams {
            source: crate::protocol::WorkspaceSource::Directory {
                path: dir,
                project_id,
            },
            title: None,
            agent: None,
            idempotency_key: Some(crate::browser::new_uuid_v4()),
        });
        if self.try_send_cmd(command) {
            self.pending_drop_workspace_creates =
                self.pending_drop_workspace_creates.saturating_add(1);
        } else {
            self.show_toast(
                Toast::failed("Workspace not created").detail(NOT_CONNECTED_SIDEBAR_DROP),
            );
        }
    }

    /// Drains native Wayland drag-and-drop events (zero cost when idle).
    pub fn drain_wayland_dnd_events(
        &mut self,
        terminal_target: Option<String>,
        ctx: &egui::Context,
        board_target: Option<crate::board::ComposerTarget>,
    ) {
        let events: Vec<_> = match &self.wayland_dnd_rx {
            Some(rx) => std::iter::from_fn(|| rx.try_recv().ok()).collect(),
            None => return,
        };
        for ev in events {
            let in_new_workspace = self.active_view == ActiveView::NewWorkspace && !self.creating;
            match ev {
                crate::wayland_dnd::WaylandDndEvent::Hovering { hovering, pos } => {
                    let was_in_sidebar = self.is_pos_in_sidebar_drop(self.wayland_dnd_pos);
                    self.wayland_dnd_hovering = hovering;
                    self.wayland_dnd_pos = if hovering { pos } else { None };
                    let now_in_sidebar =
                        hovering && self.is_pos_in_sidebar_drop(self.wayland_dnd_pos);
                    if was_in_sidebar != now_in_sidebar {
                        ctx.request_repaint();
                    }
                }
                crate::wayland_dnd::WaylandDndEvent::Motion(pos) => {
                    let was_in_sidebar = self.is_pos_in_sidebar_drop(self.wayland_dnd_pos);
                    self.wayland_dnd_pos = Some(pos);
                    let now_in_sidebar = self.is_pos_in_sidebar_drop(self.wayland_dnd_pos);
                    if was_in_sidebar != now_in_sidebar {
                        ctx.request_repaint();
                    }
                }
                crate::wayland_dnd::WaylandDndEvent::DroppedPaths { paths, pos } => {
                    let drop_pos = pos.or(self.wayland_dnd_pos);
                    self.wayland_dnd_hovering = false;
                    self.wayland_dnd_pos = None;
                    if self.is_pos_in_sidebar_drop(drop_pos) {
                        self.handle_sidebar_dropped_paths(&paths);
                    } else if let Some(target) = board_target.clone() {
                        self.stage_board_attachments(ctx, target, move || paths.into_iter()
                            .map(|path| Ok(crate::board::AttachmentSource::Path(path))).collect());
                    } else {
                        self.handle_dropped_paths_for_target(&paths, terminal_target.clone());
                    }
                }
                crate::wayland_dnd::WaylandDndEvent::DroppedImage { bytes, mime } => {
                    self.wayland_dnd_hovering = false;
                    self.wayland_dnd_pos = None;
                    if let Some(target) = board_target.clone() {
                        let ext = match mime.as_str() {
                            "image/jpeg" => "jpg",
                            "image/webp" => "webp",
                            "image/gif" => "gif",
                            _ => "png",
                        };
                        self.stage_board_attachments(ctx, target, move || vec![
                            Ok(crate::board::AttachmentSource::Bytes(format!("Dropped.{ext}"), bytes.into()))
                        ]);
                    } else {
                        self.handle_dropped_image_bytes_for_target(
                            bytes,
                            mime == "image/png",
                            terminal_target.clone(),
                        );
                    }
                }
                crate::wayland_dnd::WaylandDndEvent::DroppedText(text) => {
                    self.wayland_dnd_hovering = false;
                    self.wayland_dnd_pos = None;
                    if let Some(terminal_id) = terminal_target.clone() {
                        self.paste_text_into_terminal(&terminal_id, text.trim());
                        self.show_toast(Toast::done("Inserted the text into the terminal"));
                        continue;
                    }
                    let target = if in_new_workspace {
                        &mut self.new_workspace.prompt
                    } else {
                        &mut self.composer_text
                    };
                    if !target.is_empty() && !target.ends_with(' ') {
                        target.push(' ');
                    }
                    target.push_str(text.trim());
                    if !in_new_workspace {
                        self.active_view = ActiveView::Conversation;
                    }
                    self.focus_composer = true;
                    self.cursor_to_end = true;
                    self.show_toast(Toast::done("Inserted the text"));
                }
            }
        }
    }
}
