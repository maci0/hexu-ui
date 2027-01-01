use super::{ActiveView, AppState};
use crate::client::UiCommand;
use crate::tabs_layout::PaneContent;
use crate::toast::Toast;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// State for one named isolated browser engine bound to its own `--user-data-dir`.
pub struct IsolatedBrowserProfile {
    pub profile_dir: PathBuf,
    pub label: String,
    pub account_id: Option<String>,
    pub handle: crate::browser::BrowserHandle,
    pub event_rx: crossbeam_channel::Receiver<crate::browser::BrowserEvent>,
    #[cfg(test)]
    pub test_commands: Option<tokio::sync::mpsc::UnboundedReceiver<crate::browser::BrowserCommand>>,
    pub tabs: Vec<crate::browser::BrowserTabSummary>,
    pub closing: HashSet<String>,
    pub selected_tab_id: Option<String>,
    pub url_draft: String,
    pub url_synced_for: Option<(String, String)>,
    pub binary_path: Option<String>,
    pub engine_running: bool,
    pub error: Option<String>,
    pub textures: HashMap<String, egui::TextureHandle>,
    pub last_viewport_sizes: HashMap<(Option<u64>, String), (u32, u32, f32)>,
    pub screencast_targets: Vec<String>,
    pub focus_url_bar: bool,
    pub prompt_draft: Option<(String, String)>,
}

/// UI state for the embedded Paseo Browser tab and MCP browser host.
#[derive(Default)]
pub struct BrowserUiState {
    pub handle: Option<crate::browser::BrowserHandle>,
    pub event_rx: Option<crossbeam_channel::Receiver<crate::browser::BrowserEvent>>,
    pub tabs: Vec<crate::browser::BrowserTabSummary>,
    /// Tabs that the user closed, while the engine still reports them.
    pub closing: HashSet<String>,
    pub selected_tab_id: Option<String>,
    pub url_draft: String,
    pub url_synced_for: Option<(String, String)>,
    /// Per-split-pane URL bar draft and `(browser_id, url)` sync key.
    pub pane_url_drafts: HashMap<u64, (String, Option<(String, String)>)>,
    pub binary_path: Option<String>,
    pub engine_running: bool,
    pub error: Option<String>,
    pub registered_host_label: Option<String>,
    pub textures: HashMap<String, egui::TextureHandle>,
    pub last_viewport_sizes: HashMap<(Option<u64>, String), (u32, u32, f32)>,
    pub screencast_targets: Vec<String>,
    pub focus_url_bar: bool,
    pub focus_url_bar_pane: Option<u64>,
    /// Split pane waiting for a newly opened browser tab to be assigned to it.
    pub pending_split_pane: Option<u64>,
    /// The answer typed for the `prompt` of a page, with the ID of its tab.
    pub prompt_draft: Option<(String, String)>,
    /// Named isolated browser engines keyed by canonical `profile_dir`.
    pub isolated_profiles: HashMap<PathBuf, IsolatedBrowserProfile>,
    /// When `Some`, the Browser view is displaying that isolated profile instead of the default profile.
    pub active_isolated_profile: Option<PathBuf>,
    /// Validated isolated profile open request queued from RPC handlers before `ctx` is passed.
    pub pending_isolated_open: Option<crate::browser::IsolatedProfileOpenRequest>,
}

impl BrowserUiState {
    pub fn active_isolated(&self) -> Option<&IsolatedBrowserProfile> {
        let dir = self.active_isolated_profile.as_ref()?;
        self.isolated_profiles.get(dir)
    }

    pub fn is_isolated_active(&self) -> bool {
        self.active_isolated().is_some()
    }
}

impl AppState {
    pub fn attach_browser(
        &mut self,
        handle: Option<crate::browser::BrowserHandle>,
        event_rx: Option<crossbeam_channel::Receiver<crate::browser::BrowserEvent>>,
    ) {
        self.browser.handle = handle;
        self.browser.event_rx = event_rx;
    }

    pub fn shutdown_browser(&mut self) {
        if let Some(ref handle) = self.browser.handle {
            handle.send(crate::browser::BrowserCommand::Shutdown);
        }
        for profile in self.browser.isolated_profiles.values() {
            profile.handle.send(crate::browser::BrowserCommand::Shutdown);
        }
        self.browser.isolated_profiles.clear();
        self.browser.active_isolated_profile = None;
        self.browser.pending_isolated_open = None;
    }

    /// Cleanly shuts down any running isolated browser engine matching `profile_dir` or `account_id`.
    pub fn shutdown_isolated_profile(
        &mut self,
        profile_dir: Option<&Path>,
        account_id: Option<&str>,
    ) -> usize {
        let canonical = profile_dir.map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        let keys: Vec<PathBuf> = self
            .browser
            .isolated_profiles
            .iter()
            .filter(|(key, profile)| {
                let dir_match = canonical.as_deref().is_some_and(|c| *key == c)
                    || profile_dir.is_some_and(|raw| *key == raw);
                let account_match = account_id
                    .filter(|id| !id.is_empty())
                    .is_some_and(|id| profile.account_id.as_deref() == Some(id));
                dir_match || account_match
            })
            .map(|(key, _)| key.clone())
            .collect();
        let count = keys.len();
        for key in keys {
            if let Some(profile) = self.browser.isolated_profiles.remove(&key) {
                profile.handle.send(crate::browser::BrowserCommand::Shutdown);
            }
            if self.browser.active_isolated_profile.as_ref() == Some(&key) {
                self.browser.active_isolated_profile = None;
            }
        }
        if count > 0 {
            self.changes.pane(crate::pane::Pane::Page);
            self.changes.pane(crate::pane::Pane::Tabs);
        }
        count
    }

    /// Switches the Browser view back from an isolated account profile to the default browser profile.
    pub fn return_to_default_browser_profile(&mut self) {
        if let Some(dir) = self.browser.active_isolated_profile.take()
            && let Some(profile) = self.browser.isolated_profiles.get_mut(&dir)
            && !profile.screencast_targets.is_empty()
        {
            profile.screencast_targets.clear();
            profile
                .handle
                .send(crate::browser::BrowserCommand::SetScreencasts {
                    browser_ids: Vec::new(),
                });
        }
        self.changes.pane(crate::pane::Pane::Page);
        self.changes.pane(crate::pane::Pane::Tabs);
    }

    pub fn open_browser_view(&mut self) {
        self.focus_mode = false;
        self.active_view = ActiveView::Browser;
        if let Some(profile) = self.browser.active_isolated() {
            profile
                .handle
                .send(crate::browser::BrowserCommand::EnsureStarted);
        } else if let Some(handle) = &self.browser.handle {
            handle.send(crate::browser::BrowserCommand::EnsureStarted);
        }
    }

    /// Queues an isolated profile open request to be executed on the next event/browser poll pass.
    pub fn queue_isolated_browser_open(
        &mut self,
        request: crate::browser::IsolatedProfileOpenRequest,
    ) {
        self.browser.pending_isolated_open = Some(request);
        self.changes.pane(crate::pane::Pane::Page);
    }

    /// Executes any queued isolated profile open request from RPC handlers or `ctx`.
    pub fn drain_pending_isolated_browser_open(&mut self, ctx: &egui::Context) {
        let pending = self
            .browser
            .pending_isolated_open
            .take()
            .or_else(|| crate::browser::take_pending_isolated_profile_open(ctx));
        if let Some(req) = pending
            && let Err(err) = self.open_in_isolated_browser_profile(
                ctx,
                &req.url,
                &req.profile_dir,
                &req.label,
                req.account_id,
            )
        {
            self.show_toast(
                Toast::failed("Could not open isolated browser profile").detail(err),
            );
        }
    }

    /// Opens a scheme-checked `http://` or `https://` URL in an isolated browser profile engine
    /// keyed by canonical `profile_dir`, completely separate from the default hexu-ui browser profile.
    pub fn open_in_isolated_browser_profile(
        &mut self,
        ctx: &egui::Context,
        raw_url: &str,
        profile_dir: &Path,
        label: &str,
        account_id: Option<String>,
    ) -> Result<(), String> {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return Err("Isolated browser profiles are unavailable on mobile.".into());
        }
        let url = crate::browser::safe_isolated_profile_url(raw_url)?;
        let canonical = crate::browser::validate_isolated_profile_dir(profile_dir)?;
        let display_label = if label.trim().is_empty() {
            canonical
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Account")
                .to_owned()
        } else {
            label.trim().to_owned()
        };

        // Stop screencasting on the default profile and any other isolated profiles.
        if !self.browser.screencast_targets.is_empty() {
            self.browser.screencast_targets.clear();
            if let Some(ref handle) = self.browser.handle {
                handle.send(crate::browser::BrowserCommand::SetScreencasts {
                    browser_ids: Vec::new(),
                });
            }
        }
        for (dir, profile) in &mut self.browser.isolated_profiles {
            if *dir != canonical && !profile.screencast_targets.is_empty() {
                profile.screencast_targets.clear();
                profile
                    .handle
                    .send(crate::browser::BrowserCommand::SetScreencasts {
                        browser_ids: Vec::new(),
                    });
            }
        }

        if let Some(existing) = self.browser.isolated_profiles.get_mut(&canonical) {
            existing.label = display_label;
            if account_id.is_some() {
                existing.account_id = account_id;
            }
        } else {
            #[cfg(not(test))]
            let (handle, event_rx) = crate::browser::spawn_browser_engine_with_profile(
                ctx.clone(),
                Some(canonical.clone()),
            );
            #[cfg(test)]
            let (handle, event_rx, test_commands) = {
                let _ = ctx;
                let (h, cmds) = crate::browser::BrowserHandle::for_tests();
                let (_tx, rx) = crossbeam_channel::unbounded();
                (h, rx, Some(cmds))
            };
            self.browser.isolated_profiles.insert(
                canonical.clone(),
                IsolatedBrowserProfile {
                    profile_dir: canonical.clone(),
                    label: display_label,
                    account_id,
                    handle,
                    event_rx,
                    #[cfg(test)]
                    test_commands,
                    tabs: Vec::new(),
                    closing: HashSet::new(),
                    selected_tab_id: None,
                    url_draft: String::new(),
                    url_synced_for: None,
                    binary_path: self.browser.binary_path.clone(),
                    engine_running: false,
                    error: None,
                    textures: HashMap::new(),
                    last_viewport_sizes: HashMap::new(),
                    screencast_targets: Vec::new(),
                    focus_url_bar: false,
                    prompt_draft: None,
                },
            );
        }

        self.browser.active_isolated_profile = Some(canonical.clone());
        self.focus_mode = false;
        self.active_view = ActiveView::Browser;
        let ws_id = self
            .selected_workspace_id
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        if let Some(profile) = self.browser.isolated_profiles.get(&canonical) {
            profile
                .handle
                .send(crate::browser::BrowserCommand::EnsureStarted);
            profile
                .handle
                .send(crate::browser::BrowserCommand::OpenTab {
                    workspace_id: ws_id,
                    url,
                    activate: true,
                });
        }
        self.changes.pane(crate::pane::Pane::Page);
        self.changes.pane(crate::pane::Pane::Tabs);
        Ok(())
    }

    /// Opens a URL in an embedded browser workspace tab using the default hexu-ui browser profile.
    pub fn open_in_paseo_browser(&mut self, raw_url: String) {
        let Some(url) = crate::browser::normalize_browser_url(&raw_url) else {
            self.show_toast(Toast::warning("This address cannot be opened").detail(raw_url));
            return;
        };
        // Normal web links always use the default hexu-ui browser profile, never an isolated account profile.
        self.return_to_default_browser_profile();
        let ws_id = self
            .selected_workspace_id
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        if self.browser.handle.is_some() {
            self.open_browser_view();
        }
        if let Some(ref handle) = self.browser.handle {
            handle.send(crate::browser::BrowserCommand::OpenTab {
                workspace_id: ws_id,
                url,
                activate: true,
            });
        } else if let Err(err) = crate::browser::open_external_url(&url) {
            self.show_toast(Toast::failed("Could not open the browser").detail(err));
        }
    }

    /// Keeps Chromium screencasting active only while the embedded Browser tab is visible.
    pub fn sync_browser_screencast(&mut self, visible: bool) {
        if let Some(active_dir) = self.browser.active_isolated_profile.clone() {
            // Pause default browser screencasts while viewing an isolated profile.
            self.sync_browser_screencasts(Vec::new());
            for (dir, profile) in &mut self.browser.isolated_profiles {
                let desired: Vec<String> = if visible && *dir == active_dir {
                    profile.selected_tab_id.clone().into_iter().collect()
                } else {
                    Vec::new()
                };
                if profile.screencast_targets != desired {
                    profile.screencast_targets = desired.clone();
                    profile
                        .handle
                        .send(crate::browser::BrowserCommand::SetScreencasts {
                            browser_ids: desired,
                        });
                }
            }
            return;
        }
        for profile in self.browser.isolated_profiles.values_mut() {
            if !profile.screencast_targets.is_empty() {
                profile.screencast_targets.clear();
                profile
                    .handle
                    .send(crate::browser::BrowserCommand::SetScreencasts {
                        browser_ids: Vec::new(),
                    });
            }
        }
        let desired = if visible {
            self.browser.selected_tab_id.clone().into_iter().collect()
        } else {
            Vec::new()
        };
        self.sync_browser_screencasts(desired);
    }

    /// Keeps Chromium screencasting active for every visible browser tab (single view or split panes).
    pub fn sync_browser_screencasts(&mut self, mut desired: Vec<String>) {
        desired.sort();
        desired.dedup();
        if self.browser.screencast_targets != desired {
            self.browser.screencast_targets = desired.clone();
            if let Some(ref handle) = self.browser.handle {
                handle.send(crate::browser::BrowserCommand::SetScreencasts {
                    browser_ids: desired,
                });
            }
        }
    }

    /// Drains browser engine updates (tab metadata, decoded frames, status) and opens the URLs that
    /// other widgets asked for in the embedded browser.
    pub fn poll_browser_events(&mut self, ctx: &egui::Context) {
        self.drain_pending_isolated_browser_open(ctx);
        if let Some(url) = crate::browser::take_pending_open_in_paseo_browser(ctx) {
            self.open_in_paseo_browser(url);
        }
        if self.last_reported_browser_workspace != self.selected_workspace_id {
            self.last_reported_browser_workspace = self.selected_workspace_id.clone();
            self.send_cmd(UiCommand::SetActiveWorkspace(
                self.selected_workspace_id.clone(),
            ));
        }
        let mut events = Vec::new();
        if let Some(ref rx) = self.browser.event_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        if !events.is_empty() {
            self.changes.pane(crate::pane::Pane::Page);
        }
        for ev in events {
            match ev {
                crate::browser::BrowserEvent::TabsChanged(mut tabs) => {
                    let prev_ids: HashSet<String> =
                        self.browser.tabs.iter().map(|t| t.browser_id.clone()).collect();
                    let closing = &mut self.browser.closing;
                    closing.retain(|id| tabs.iter().any(|tab| tab.browser_id == *id));
                    tabs.retain(|tab| !closing.contains(&tab.browser_id));
                    if self.cua.tailremote_pending_open
                        && let Some(new_tab) =
                            tabs.iter().rev().find(|t| !prev_ids.contains(&t.browser_id))
                    {
                        self.cua.tailremote_pending_open = false;
                        self.cua.tailremote_tab_id = Some(new_tab.browser_id.clone());
                    }
                    if let Some(tr_id) = self.cua.tailremote_tab_id.as_deref()
                        && !tabs.iter().any(|t| t.browser_id == tr_id)
                    {
                        self.cua.tailremote_tab_id = None;
                        self.cua.tailremote_loaded_url = None;
                    }
                    let tr_id = self.cua.tailremote_tab_id.as_deref();
                    let existing_selected = self
                        .browser
                        .selected_tab_id
                        .as_ref()
                        .filter(|id| {
                            Some(id.as_str()) != tr_id && tabs.iter().any(|t| &t.browser_id == *id)
                        })
                        .cloned();
                    self.browser.selected_tab_id = existing_selected.or_else(|| {
                        tabs.iter()
                            .rev()
                            .find(|t| Some(t.browser_id.as_str()) != tr_id)
                            .map(|t| t.browser_id.clone())
                    });
                    let live: HashSet<&str> = tabs.iter().map(|t| t.browser_id.as_str()).collect();
                    self.browser.textures.retain(|k, _| live.contains(k.as_str()));
                    self.browser
                        .last_viewport_sizes
                        .retain(|(_, id), _| live.contains(id.as_str()));
                    if let Some(pane_id) = self.browser.pending_split_pane {
                        if let Some(new_tab) = tabs
                            .iter()
                            .rev()
                            .find(|t| Some(t.browser_id.as_str()) != tr_id && !prev_ids.contains(&t.browser_id))
                        {
                            self.browser.pending_split_pane = None;
                            let bid = new_tab.browser_id.clone();
                            if let Some(layout) = &mut self.split_layout
                                && layout.pane_ids().contains(&pane_id)
                            {
                                layout.set_pane_content(pane_id, Some(PaneContent::browser(Some(bid))));
                                layout.active_pane = pane_id;
                            }
                        }
                    }
                    self.browser.tabs = tabs;
                    if self.is_split_showing_browser() {
                        self.changes.pane(crate::pane::Pane::Conversation);
                        self.changes.pane(crate::pane::Pane::Tabs);
                    }
                }
                crate::browser::BrowserEvent::TabActivated(id) => {
                    if self.cua.tailremote_tab_id.as_deref() != Some(id.as_str())
                        && self.browser.tabs.iter().any(|tab| tab.browser_id == id)
                    {
                        self.browser.selected_tab_id = Some(id);
                    }
                }
                crate::browser::BrowserEvent::Alert(message) => {
                    let message = crate::display::head(&message, 300);
                    self.show_toast(Toast::note("The page says").detail(message));
                }
                crate::browser::BrowserEvent::Frame(frame) => {
                    if self.browser.closing.contains(&frame.browser_id) {
                        continue;
                    }
                    if self.is_split_showing_browser() {
                        self.changes.pane(crate::pane::Pane::Conversation);
                    }
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [frame.width, frame.height],
                        &frame.rgba,
                    );
                    if let Some(tex) = self.browser.textures.get_mut(&frame.browser_id) {
                        tex.set(image, egui::TextureOptions::LINEAR);
                    } else {
                        let tex = ctx.load_texture(
                            format!("paseo_browser_{}", frame.browser_id),
                            image,
                            egui::TextureOptions::LINEAR,
                        );
                        self.browser.textures.insert(frame.browser_id, tex);
                    }
                }
                crate::browser::BrowserEvent::Status {
                    binary,
                    error,
                    running,
                } => {
                    self.browser.binary_path = binary;
                    self.browser.error = error;
                    self.browser.engine_running = running;
                }
            }
        }

        // Poll events from every isolated browser profile engine.
        let mut alerts = Vec::new();
        let mut active_changed = false;
        let active_dir = self.browser.active_isolated_profile.clone();
        for (dir, profile) in &mut self.browser.isolated_profiles {
            let mut iso_events = Vec::new();
            while let Ok(ev) = profile.event_rx.try_recv() {
                iso_events.push(ev);
            }
            if !iso_events.is_empty() && active_dir.as_ref() == Some(dir) {
                active_changed = true;
            }
            let key_tag = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("isolated")
                .to_owned();
            for ev in iso_events {
                match ev {
                    crate::browser::BrowserEvent::TabsChanged(mut tabs) => {
                        profile
                            .closing
                            .retain(|id| tabs.iter().any(|tab| tab.browser_id == *id));
                        tabs.retain(|tab| !profile.closing.contains(&tab.browser_id));
                        let existing_selected = profile
                            .selected_tab_id
                            .as_ref()
                            .filter(|id| tabs.iter().any(|t| &t.browser_id == *id))
                            .cloned();
                        profile.selected_tab_id = existing_selected
                            .or_else(|| tabs.last().map(|t| t.browser_id.clone()));
                        let live: HashSet<&str> =
                            tabs.iter().map(|t| t.browser_id.as_str()).collect();
                        profile.textures.retain(|k, _| live.contains(k.as_str()));
                        profile
                            .last_viewport_sizes
                            .retain(|(_, id), _| live.contains(id.as_str()));
                        profile.tabs = tabs;
                    }
                    crate::browser::BrowserEvent::TabActivated(id) => {
                        if profile.tabs.iter().any(|tab| tab.browser_id == id) {
                            profile.selected_tab_id = Some(id);
                        }
                    }
                    crate::browser::BrowserEvent::Alert(message) => {
                        alerts.push(message);
                    }
                    crate::browser::BrowserEvent::Frame(frame) => {
                        if profile.closing.contains(&frame.browser_id) {
                            continue;
                        }
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [frame.width, frame.height],
                            &frame.rgba,
                        );
                        if let Some(tex) = profile.textures.get_mut(&frame.browser_id) {
                            tex.set(image, egui::TextureOptions::LINEAR);
                        } else {
                            let tex = ctx.load_texture(
                                format!("paseo_browser_iso_{}_{}", key_tag, frame.browser_id),
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            profile.textures.insert(frame.browser_id, tex);
                        }
                    }
                    crate::browser::BrowserEvent::Status {
                        binary,
                        error,
                        running,
                    } => {
                        profile.binary_path = binary;
                        profile.error = error;
                        profile.engine_running = running;
                    }
                }
            }
        }
        if active_changed {
            self.changes.pane(crate::pane::Pane::Page);
        }
        for message in alerts {
            let message = crate::display::head(&message, 300);
            self.show_toast(Toast::note("The page says").detail(message));
        }
    }
}
