mod accounts;
mod agent_data;
mod agent_graph;
#[cfg(target_os = "android")]
pub mod android;
mod alerts;
#[cfg(target_os = "macos")]
mod alerts_macos;
mod answers;
mod arena;
mod ask;
mod band;
mod benchmarks;
mod board;
#[cfg(feature = "bench")]
mod bench;
mod browser;
mod budgets;
mod bug_reports;
mod client;
mod clipboard;
mod clipboard_sync;
mod compaction;
mod config;
mod cron;
mod connection;
mod cpu_limit;
mod crash;
mod cua;
#[cfg(not(target_arch = "wasm32"))]
mod daemon_socket;
mod deep_link;
#[cfg(not(target_arch = "wasm32"))]
mod device_auth;
mod dictation;
mod diff_cache;
mod diff_highlight;
mod diff_stream;
mod display;
mod file_dialog;
#[cfg(target_os = "linux")]
mod flatpak_portal;
mod flow;
mod folder_sizes;
mod font_cache;
mod frame_pacer;
mod frame_stats;
#[cfg(not(target_arch = "wasm32"))]
mod from_tpui;
mod fs_stats;
mod gpu;
mod highlight;
mod host;
mod host_layout;
mod icon_atlas;
mod icon_data;
mod icons;
#[cfg(target_os = "linux")]
mod io_throttle;
#[cfg(target_os = "ios")]
pub mod ios;
mod jrpg_avatar;
mod keybindings;
mod known_good;
mod local_diff;
mod loss;
#[cfg(target_os = "macos")]
mod mac_menu;
#[cfg(target_os = "macos")]
#[path = "../macos/appkit.rs"]
mod macos_appkit;
mod manager;
mod markdown;
mod media;
mod mermaid;
mod microvm;
#[cfg(any(target_os = "android", target_os = "ios"))]
mod mobile;
mod mono_font;
mod motion;
mod navigate;
mod pane;
#[cfg(not(target_arch = "wasm32"))]
mod paseo_tables;
mod perf;
#[path = "../install/paseo_home.rs"]
#[allow(dead_code, reason = "hexu makes the link")]
mod paseo_home;
mod places;
mod plugin_aot;
#[cfg(feature = "wasm-plugins")]
pub mod plugin_wasm;
mod plugin_slots;
mod plugin_facts;
mod plugin_link;
mod plugins;
mod port_forward;
mod prefetch;
mod processes;
mod protocol;
mod prompt_image;
mod prompt_recall;
mod qr;
mod queue;
mod redact;
#[cfg(not(target_arch = "wasm32"))]
mod relay;
mod releases;
mod resume_command;
mod render_cache;
mod rose_pine;
mod scratch;
mod search;
mod secret_mask;
mod self_install;
mod session;
mod session_import;
mod sidebar_tree;
mod smooth_scroll;
mod sound;
#[cfg(any(target_os = "macos", windows))]
mod sound_device;
mod spydr;
mod stale;
mod startup_perf;
mod statistics;
mod skills;
mod state;
#[cfg(hexu_ui_ghostty)]
mod terminal;
mod terminal_osc;
mod subagents;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tabbar;
mod tabs_layout;
mod theme;
mod theme_list;
pub mod time;
mod timeline_cache;
mod toast;
mod hexu_cli;
mod tracked;
mod transcript_export;
mod turbopaseo;
mod ui;
mod units;
mod update;
#[cfg(target_os = "linux")]
mod vulkan_drivers;
#[cfg(test)]
#[path = "../windows/resource.rs"]
mod win_resource;
mod desktop_dnd;
mod wayland_dnd;
pub mod web;
mod gruvbox;
mod macos9;
mod tokyo_night;
mod catppuccin;
mod high_contrast;
mod nextstep;
mod eink;
mod win2k;
mod winxp;
mod worktrees;

#[cfg(not(target_arch = "wasm32"))]
mod native_app {
use super::*;
use crate::client::spawn_daemon_client;
use crate::config::{AppConfig, SavedHost, TitlebarStyle};
use crate::icons::{FileIcon, Icon};
use crate::session::{Session, SessionKeeper};
use crate::state::AppState;
use crate::theme::ThemeKind;
use crate::toast::Toast;
use crate::update::Updater;
use std::path::PathBuf;
use std::sync::Arc;
use crate::time::Instant;

struct StartupMeta {
    text_rendering: fastframe_text::TextRendering,
    build_time: Option<String>,
    discovered_hosts: Vec<SavedHost>,
}

/// Fonts that are ready for the first frame.
struct StartupFonts {
    definitions: egui::FontDefinitions,
    /// Loaded, with the letters that the first frame draws most.
    loaded: Option<egui::epaint::text::Fonts>,
    /// Where `definitions` come from, if they are the ones of an earlier start.
    kept: Option<font_cache::Kept>,
}

pub(crate) struct StartupPreload {
    fonts_rx: crossbeam_channel::Receiver<StartupFonts>,
    meta_rx: crossbeam_channel::Receiver<StartupMeta>,
}

/// What `egui-wgpu` asks of a device.
const MAX_TEXTURE_SIDE: usize = 8192;

/// Loads `definitions` in a context of its own, which takes longer than the rest of the first frame.
/// A wrong `pixels_per_point` costs time and changes nothing else.
fn load_fonts(
    mut definitions: egui::FontDefinitions,
    theme: ThemeKind,
    text_rendering: &fastframe_text::TextRendering,
    config: &AppConfig,
    pixels_per_point: f32,
) -> StartupFonts {
    use fastframe_fonts::Weight;
    if theme.has_classic_font() {
        win2k::text_rendering(text_rendering).apply_to(&mut definitions);
    } else {
        text_rendering.apply_to(&mut definitions);
    }
    let ctx = egui::Context::default();
    ctx.set_fonts(definitions.clone());
    theme::apply_theme(&ctx, theme, text_rendering);
    ctx.input_mut(|input| {
        input.pixels_per_point = pixels_per_point;
        input.max_texture_side = MAX_TEXTURE_SIDE;
    });
    let letters: String = (' '..='~').collect();
    let interface = config.ui_font_size;
    ctx.fonts_mut(|fonts| {
        for font in [
            Weight::Regular.font_id(interface),
            Weight::Medium.font_id(interface),
            Weight::SemiBold.font_id(interface),
        ] {
            fonts.layout_no_wrap(letters.clone(), font, egui::Color32::WHITE);
        }
    });
    startup_perf::mark("fonts_loaded");
    StartupFonts { definitions, loaded: ctx.take_fonts(), kept: None }
}

impl StartupPreload {
    /// Spawns font discovery, desktop text-rendering detection, TZ build-time lookup,
    /// external host discovery, and startup shell icon pre-rasterization in parallel with
    /// `eframe`'s window and GPU initialization.
    pub(crate) fn spawn(daemon_url: String, config: &AppConfig, theme: ThemeKind, pixels_per_point: f32) -> Self {
        let ui_font_size = config.ui_font_size;
        let is_classic = theme.has_classic_font();
        let font_config = config.clone();
        let (kept_tx, kept_rx) = crossbeam_channel::bounded(1);
        let (text_tx, text_rx) = crossbeam_channel::bounded(1);
        let (fonts_tx, fonts_rx) = crossbeam_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-init-fonts".into())
            .spawn(move || {
                // The first frame waits for these, so not at a lower priority.
                let kept = if is_classic { None } else { font_cache::load() };
                let _ = kept_tx.send(kept.as_ref().map(|(kept, _)| kept.rendering()));
                let (kept, found) = match kept {
                    Some((kept, fonts)) => (Some(kept), fonts),
                    None => {
                        // Finds the interface font, which `fonts_of` then has, while that looks
                        // through the installed ones.
                        let _ = std::thread::Builder::new().name("hexu-ui-init-face".into()).spawn(|| {
                            fastframe_fonts::FontSetup::default().system_fallbacks(false).definitions()
                        });
                        (None, theme::fonts_of(is_classic))
                    }
                };
                let mut fonts = found.clone();
                mono_font::add_to(&mut fonts, &font_config.mono_font);
                let text_rendering = text_rx.recv().unwrap_or_else(|_| fastframe_text::detect());
                let is_new = kept.is_none() && !is_classic;
                let loaded = load_fonts(fonts, theme, &text_rendering, &font_config, pixels_per_point);
                let _ = fonts_tx.send(StartupFonts { kept, ..loaded });
                if is_new {
                    font_cache::save(&found, &text_rendering);
                }
            });

        let (meta_tx, meta_rx) = crossbeam_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-init-meta".into())
            .spawn(move || {
                let text_rendering = kept_rx.recv().ok().flatten().unwrap_or_else(fastframe_text::detect);
                let _ = text_tx.send(text_rendering);
                let build_time = update::build_time();
                let discovered_hosts = AppConfig::discover_hosts(&daemon_url);
                let _ = meta_tx.send(StartupMeta {
                    text_rendering,
                    build_time,
                    discovered_hosts,
                });
                perf::lower_worker_thread_priority();
                // Reuse this worker to pre-rasterize initial shell icons while GPU init finishes.
                icon_atlas::preload_startup_icons(ui_font_size, pixels_per_point);
            });

        Self { fonts_rx, meta_rx }
    }
}

struct WgpuDrawProbe {
    bench_startup: bool,
}

impl eframe::egui_wgpu::CallbackTrait for WgpuDrawProbe {
    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        _render_pass: &mut eframe::wgpu::RenderPass<'static>,
        _callback_resources: &eframe::egui_wgpu::CallbackResources,
    ) {
        startup_perf::mark("first_gpu_draw_end");
        if !self.bench_startup {
            startup_perf::report_once();
        }
    }
}

pub(crate) struct HexuApp {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    tabbar: Option<tabbar::Server>,
    deep_link_server: Option<deep_link::Server>,
    pub(crate) state: AppState,
    ctx: egui::Context,
    /// `None` if no session storage path exists.
    session: Option<SessionKeeper>,
    updater: Option<Updater>,
    updater_started: bool,
    /// To be checked once the window is shown.
    kept_fonts: Option<font_cache::Kept>,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    desktop_drag: Option<desktop_dnd::DesktopDrag>,
    pending_wayland_ptrs: Option<wayland_dnd::WaylandPtrs>,
    wayland_dnd_guard: Option<wayland_dnd::WaylandDndGuard>,
    bench_startup: bool,
    uses_wgpu: bool,
    first_ui_started: bool,
    /// The time of the last frame that was shown.
    shown_at: Option<f64>,
    redraw_started: f64,
    first_ui_finished: bool,
    health: known_good::Health,
    #[cfg(feature = "bench")]
    script: Option<bench::Script>,
}

impl HexuApp {
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        mut daemon_url: String,
        password: Option<String>,
        theme_kind: ThemeKind,
        mut config: AppConfig,
        session: Option<(PathBuf, Session)>,
        preload: StartupPreload,
        bench_startup: bool,
        initial_deep_link: Option<deep_link::DeepLink>,
    ) -> Self {
        startup_perf::mark("app_new_start");

        // 1. Install raster + lazy-font SVG image loaders and the embedded icons
        media::install_fast_image_loaders(&cc.egui_ctx);
        fastframe_icons::install::<Icon>(&cc.egui_ctx);
        fastframe_icons::install::<FileIcon>(&cc.egui_ctx);
        startup_perf::mark("after_image_loaders");

        // 2. Text rendering, build time and discovered hosts. Usually ready by now; waits if not,
        // so that frame 0 has the final hinting and gamma.
        let (text_rendering, build_time) = match preload.meta_rx.recv() {
            Ok(meta) => {
                if config.merge_hosts(meta.discovered_hosts) {
                    config.save();
                }
                daemon_url = config.with_relay_key(daemon_url);
                (meta.text_rendering, meta.build_time)
            }
            Err(_) => (fastframe_text::detect(), update::build_time()),
        };
        startup_perf::mark("after_text_detect");

        let drawn = config.startup_theme(theme_kind);

        // 3. Font definitions. Usually ready by now; waits if not, so that frame 0 never draws a
        // fallback font or shifts text.
        let fonts = preload.fonts_rx.recv().unwrap_or_else(|_| {
            let mut fonts = fastframe_fonts::FontSetup::default().definitions();
            mono_font::add_to(&mut fonts, mono_font::INCLUDED);
            load_fonts(fonts, drawn, &text_rendering, &config, 1.0)
        });
        startup_perf::mark("after_font_definitions");
        cc.egui_ctx.set_fonts(fonts.definitions);
        if let Some(loaded) = fonts.loaded {
            cc.egui_ctx.give_fonts(loaded);
        }
        startup_perf::mark("after_set_fonts");
        let kept_fonts = fonts.kept;

        ui::accept_slow_clicks(&cc.egui_ctx);

        // 4. Spawn background embedded browser engine (Chromium launches lazily) + Tokio WebSocket daemon client
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let (browser_handle, browser_event_rx) = {
            let (h, rx) = browser::spawn_browser_engine(cc.egui_ctx.clone());
            (Some(h), Some(rx))
        };
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let (browser_handle, browser_event_rx): (
            Option<browser::BrowserHandle>,
            Option<crossbeam_channel::Receiver<browser::BrowserEvent>>,
        ) = (None, None);

        let client = (!cfg!(any(target_os = "ios", target_os = "android")) || !daemon_url.is_empty()).then(|| {
            spawn_daemon_client(
                daemon_url.clone(),
                password.clone(),
                cc.egui_ctx.clone(),
                browser_handle.clone(),
            )
        });
        startup_perf::mark("after_daemon_spawn");

        let mut state = AppState::new(
            daemon_url,
            password,
            theme_kind,
            text_rendering,
            client,
            config,
        );
        state.attach_browser(browser_handle, browser_event_rx);
        state.build_time = build_time;
        // 5. Apply exact Paseo theme palette + fastframe-ui look
        let initial_bare =
            !ui::titlebar::uses_native_decorations(drawn, state.config.titlebar_style);
        ui::titlebar::init_decorations(&cc.egui_ctx, initial_bare);
        state.sync_theme(&cc.egui_ctx);
        ui::titlebar::sync(&cc.egui_ctx, &state);
        startup_perf::mark("after_app_state_new");

        let pending_wayland_ptrs = wayland_dnd::wayland_ptrs(cc);
        startup_perf::mark("after_wayland_dnd");

        let session = session.map(|(dir, session)| {
            let window = session.window;
            session.restore(&cc.egui_ctx, &mut state, &dir);
            state.spydr.dir = Some(dir.clone());
            state.bug_reports.dir = Some(dir.clone());
            let mut keeper = SessionKeeper::new(dir, window);
            keeper.seed_drafts(&state);
            keeper
        });
        startup_perf::mark("after_session_restore");
        if AppConfig::take_unreadable() {
            state.show_toast(
                Toast::warning("Settings could not be read")
                    .detail("Defaults are in use. The old file is kept as config.json.broken"),
            );
        }
        match update::takeover() {
            Some(update::Takeover::Update) => state.show_toast(Toast::done("Updated")),
            Some(update::Takeover::Rollback) => {
                state.show_toast(Toast::failed("The update did not start").detail("The earlier version is back"));
            }
            Some(update::Takeover::Restart) | None => {}
        }
        let uses_wgpu = cc.wgpu_render_state.is_some();
        pane::use_gpu(cc.wgpu_render_state.clone());
        state.panes = pane::Panes::for_renderer();
        state.frame_stats.gpu = cc.wgpu_render_state.as_ref().map(|render| {
            ui::vibe::set_target_format(&cc.egui_ctx, render.target_format);
            ui::glass::set_target_format(&cc.egui_ctx, render.target_format);
            let card = render.adapter.get_info();
            format!("{}, {:?}", card.name, card.backend)
        });
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if state.frame_stats.gpu.is_none() {
            state.frame_stats.gpu = cc.gl.as_ref().map(|gl| {
                use eframe::glow::HasContext as _;
                let renderer = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                format!("{renderer}, OpenGL")
            });
        }
        if let Some(gpu) = &state.frame_stats.gpu {
            crash::set_gpu(gpu);
        }
        // After the eframe and GPU driver threads have spawned, so that only the UI thread is
        // promoted.
        perf::set_frame_threads_realtime(state.config.vsync);
        perf::promote_ui_thread_realtime();
        {
            let pacer = state.frame_pacer.clone();
            cc.egui_ctx.map_request_repaint_callback(move |mut info| {
                info.delay = pacer.pace_delay(info.delay);
                info
            });
        }
        if let Some(link) = initial_deep_link {
            state.handle_deep_link(link, &cc.egui_ctx);
        }
        startup_perf::mark("app_new_end");
        Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            tabbar: if bench_startup {
                None
            } else {
                tabbar::Server::start(cc.egui_ctx.clone())
                    .map_err(|err| log::warn!("could not start tab bar control: {err}"))
                    .ok()
            },
            deep_link_server: if bench_startup {
                None
            } else {
                deep_link::Server::start(cc.egui_ctx.clone())
                    .map_err(|err| log::debug!("could not start deep-link listener: {err}"))
                    .ok()
            },
            state,
            ctx: cc.egui_ctx.clone(),
            session,
            updater: None,
            updater_started: false,
            kept_fonts,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            desktop_drag: desktop_dnd::DesktopDrag::new(cc),
            pending_wayland_ptrs,
            wayland_dnd_guard: None,
            bench_startup,
            uses_wgpu,
            first_ui_started: false,
            shown_at: None,
            redraw_started: 0.0,
            first_ui_finished: false,
            health: known_good::Health::default(),
            #[cfg(feature = "bench")]
            script: bench::Script::from_env(),
        }
    }

    fn is_scripted(&self) -> bool {
        #[cfg(feature = "bench")]
        {
            self.script.is_some()
        }
        #[cfg(not(feature = "bench"))]
        {
            false
        }
    }

    fn poll_deferred_startup(&mut self) {
        if self.first_ui_finished && !self.bench_startup {
            if let Some(ptrs) = self.pending_wayland_ptrs.take()
                && let Some((rx, guard)) =
                    wayland_dnd::spawn_wayland_dnd_from_ptrs(ptrs, self.ctx.clone())
            {
                self.state.wayland_dnd_rx = Some(rx);
                self.wayland_dnd_guard = Some(guard);
            }
            if !self.updater_started {
                self.updater_started = true;
                self.state.processes.recover_qos(&self.ctx);
                self.state.processes.enable_diagnostics(&self.ctx);
                icon_atlas::clear_preloaded_icons();
                if background_updates_enabled(self.bench_startup, self.is_scripted()) {
                    self.updater = Updater::spawn(self.state.config.updates_automatically(), &self.ctx);
                }
                self.state.managed_by_hexu = releases::is_managed_by_hexu();
                perf::keep_in_memory();
                if let Some(kept) = self.kept_fonts.take() {
                    self.state.mono_font.check(&self.ctx, kept);
                }
            }
        }
    }

    fn save_session(&mut self) {
        AppConfig::flush_saves();
        self.state.spydr.save();
        if let Some(session) = &mut self.session {
            session.save(&self.ctx, &self.state);
        }
    }

    /// Takes the news of the threads that look for updates. Returns whether a new build is on disk
    /// and the user has paused.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn take_updates(&mut self) -> bool {
        let (update_changed, update_installed_cli) = self.state.hexu_updates.poll(&self.ctx);
        let state = &mut self.state;
        let updates = &mut state.hexu_updates;
        if std::mem::take(&mut updates.installer.relaunch) {
            updates.installer.launch(
                &self.ctx, state.daemon_url.clone(), state.daemon_password.clone(), state.theme.name().replace(' ', "-"),
            );
        }
        let (changed, refresh) = updates.installer.poll(&self.ctx);
        if changed || update_changed || update_installed_cli {
            state.changes.everything();
            self.ctx.request_repaint();
        }
        if refresh {
            updates.cli_installed();
        }
        if refresh || update_installed_cli {
            state.daemon_control.cli_installed();
        }
        let check_now = std::mem::take(&mut state.check_updates_requested);
        let install_now = std::mem::take(&mut state.install_update_requested);
        let Some(updater) = &mut self.updater else {
            return false;
        };
        state.hexu_updates.keep_checking(&self.ctx, Instant::now());
        let paused = updater.poll(&self.ctx);
        let releases_status = if let Some(releases) = &mut updater.releases {
            if install_now {
                releases.install_now();
            } else if check_now {
                releases.check_now();
            }
            releases.poll(state.config.updates_automatically());
            Some(&releases.status)
        } else {
            None
        };
        if sync_updater_state(
            state,
            updater.available,
            &updater.version,
            &updater.skipped,
            releases_status,
        ) {
            state.changes.everything();
            self.ctx.request_repaint();
        }
        paused
    }

    /// Restarts into a new build when the user asked for it or has paused.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn poll_update(&mut self) {
        let paused = self.take_updates();
        ui::update_toast::poll(&self.ctx, &mut self.state);
        let updates = &self.state.hexu_updates;
        // They run `hexu`, which tells this process how it went.
        let is_busy = updates.installer.progress.is_some() || updates.is_updating() || updates.is_restarting_daemon();
        if self.updater.is_none() || is_busy || !self.state.takes_restart(paused) {
            return;
        }
        self.save_session();
        let state = &mut self.state;
        let theme = state.theme.name().replace(' ', "-");
        let password = state.daemon_password.as_deref();
        if let Some(updater) = &mut self.updater {
            let err = updater.restart(&state.daemon_url, password, &theme);
            log::warn!("could not restart: {err}");
            state.update_ready = false;
            state.update_wanted = false;
            state.show_toast(Toast::failed("Could not restart").detail("The old build keeps running"));
            self.ctx.request_repaint();
        }
    }
}

/// Syncs background updater state into `AppState`, returning whether any visible update state
/// changed so retained panes dirty and repaint immediately without waiting for pointer input.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn sync_updater_state(
    state: &mut AppState,
    available: bool,
    version: &Option<String>,
    skipped: &Option<known_good::Skipped>,
    releases_status: Option<&releases::ReleaseStatus>,
) -> bool {
    let mut changed = false;
    if state.update_ready != available {
        state.update_ready = available;
        changed = true;
    }
    if state.update_version != *version {
        state.update_version.clone_from(version);
        changed = true;
    }
    if state.update_skipped != *skipped {
        state.update_skipped.clone_from(skipped);
        changed = true;
    }
    if let Some(status) = releases_status {
        if !state.updates_itself {
            state.updates_itself = true;
            changed = true;
        }
        if state.update_status != *status {
            state.update_status.clone_from(status);
            changed = true;
        }
    }
    changed
}

/// `surface` with frames that wait for the display, or do not. Without support for the latter they wait.
fn with_vsync(
    surface: eframe::egui_wgpu::SurfaceConfig,
    vsync: bool,
) -> eframe::egui_wgpu::SurfaceConfig {
    use eframe::wgpu::PresentMode;
    let present_mode = if vsync { PresentMode::AutoVsync } else { PresentMode::AutoNoVsync };
    eframe::egui_wgpu::SurfaceConfig { present_mode, ..surface }
}

/// Returns the updated surface config when `vsync` differs from `surface`, or `None` if already in sync.
#[cfg(test)]
fn vsync_surface_update(
    surface: Option<eframe::egui_wgpu::SurfaceConfig>,
    vsync: bool,
) -> Option<eframe::egui_wgpu::SurfaceConfig> {
    let surface = surface?;
    let wanted = with_vsync(surface, vsync);
    (wanted != surface).then_some(wanted)
}

/// Applies `vsync` and CUA low-latency swapchain depth (`desired_maximum_frame_latency = 1`
/// while the user actively controls a desktop) to `frame`'s wgpu surface configuration.
fn sync_surface_config(frame: &mut eframe::Frame, vsync: bool, low_latency: bool) -> bool {
    let Some(surface) = frame.wgpu_surface_config() else {
        return false;
    };
    let mut wanted = with_vsync(surface, vsync);
    let default_latency = eframe::egui_wgpu::SurfaceConfig::HIGH_THROUGHPUT.desired_maximum_frame_latency;
    wanted.desired_maximum_frame_latency = if low_latency { Some(1) } else { default_latency };
    if wanted == surface {
        return false;
    }
    let vsync_changed = wanted.present_mode != surface.present_mode;
    frame.set_wgpu_surface_config(wanted);
    if vsync_changed {
        perf::set_frame_threads_realtime(vsync);
    }
    vsync_changed
}

impl eframe::App for HexuApp {
    fn redraw_delay(&mut self) -> std::time::Duration {
        let started = Instant::now();
        let delay = self.state.frame_pacer.try_begin_frame(started);
        if delay.is_zero() {
            self.redraw_started = started.duration_since(self.state.start_instant).as_secs_f64();
        }
        delay
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if let Some(drag) = &mut self.desktop_drag {
            drag.sample(ctx, input, &mut self.state);
        }
        ui::cua::forward_raw_input_early(ctx, &mut self.state, input);
        ui::titlebar::reconcile_os_drag_input(ctx, input);
        if self.state.palette.classic_controls() {
            win2k::steer_scroll_bars(ctx, input);
        }
        #[cfg(target_os = "macos")]
        mac_menu::drain(ctx, input);
        #[cfg(target_os = "ios")]
        ios::update_insets(input);
        #[cfg(target_os = "android")]
        {
            android::update_insets(input);
            android::update_ime(input);
        }
        #[cfg(all(feature = "bench", not(any(target_os = "macos", target_os = "ios"))))]
        if let Some(script) = &mut self.script {
            script.drive(ctx, input, &mut self.state);
        }
    }

    /// The only callback `eframe` runs while minimized or occluded, when notifications matter most.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        mobile::apply_request(&mut self.state, ctx);
        #[cfg(target_os = "android")]
        android::clipboard_image::apply(&mut self.state);
        if background_updates_enabled(self.bench_startup, self.is_scripted()) {
            self.health.poll(ctx, self.first_ui_finished);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(tabbar) = &self.tabbar {
            tabbar.poll(&mut self.state);
        }
        if let Some(server) = &self.deep_link_server {
            for link in server.poll() {
                self.state.handle_deep_link(link, ctx);
            }
        }
        for link in deep_link::drain_platform_incoming(ctx) {
            self.state.handle_deep_link(link, ctx);
        }
        // Input clock freezes while hidden.
        let hidden = self.shown_at == Some(ctx.input(|i| i.time)) && ctx.current_pass_index() == 0;
        if hidden {
            self.state.work_while_hidden(ctx);
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if background_updates_enabled(self.bench_startup, self.is_scripted()) && self.updater.is_some() {
                let (update_changed, _) = self.state.hexu_updates.poll(ctx);
                if update_changed {
                    self.state.changes.everything();
                }
                self.state.hexu_updates.keep_checking(ctx, Instant::now());
                if self.state.managed_by_hexu
                    && self
                        .state
                        .hexu_updates
                        .installs_hexu_ui(self.state.config.updates_automatically())
                {
                    self.state.hexu_updates.install_hexu_ui(ctx);
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !self.first_ui_started {
            self.first_ui_started = true;
            startup_perf::mark("first_ui_start");
        }
        self.shown_at = Some(ui.input(|i| i.time));
        crash::set_page(self.state.active_view);
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        self.poll_deferred_startup();
        if self.ctx.current_pass_index() == 0 {
            let now = self.redraw_started;
            let previous = frame.info().cpu_usage;
            if let Some(seconds) = previous
                && let Some(history) = self.state.processes.diagnostics()
            {
                history.record_frame(seconds);
            }
            let stats = &mut self.state.frame_stats;
            stats.begin_frame(now, perf::cpu_time, previous, eframe::egui_wgpu::winit::thread_time());
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            let area = ui.max_rect().intersect(self.ctx.content_rect());
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(area));
            content.set_clip_rect(area.intersect(ui.clip_rect()));
            ui::render_app(&mut content, &mut self.state);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        ui::render_app(ui, &mut self.state);
        #[cfg(target_os = "android")]
        android::sync_keyboard(&self.ctx);
        // Sync after UI runs so VSync, Max FPS, and CUA low-latency swapchain depth apply on this frame.
        self.state.sync_max_fps(&self.ctx);
        let cua_low_latency = self
            .state
            .cua
            .status
            .as_ref()
            .is_some_and(crate::cua::CuaStatus::controls_desktop);
        if sync_surface_config(frame, self.state.config.vsync, cua_low_latency) {
            self.state.on_vsync_changed(&self.ctx);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        self.poll_update();
        if let Some(session) = &mut self.session
            && !self.state.scrolling.is_active()
        {
            session.tick(&self.ctx, &self.state);
        }
        if !self.first_ui_finished && !self.ctx.will_discard() {
            self.first_ui_finished = true;
            startup_perf::mark("first_ui_end");
            if startup_perf::is_enabled() {
                let bench_startup = self.bench_startup;
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0));
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                let cb = if self.uses_wgpu {
                    eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        WgpuDrawProbe { bench_startup },
                    )
                } else {
                    egui::PaintCallback {
                        rect,
                        callback: Arc::new(eframe::egui_glow::CallbackFn::new(
                            move |_info, _painter| {
                                startup_perf::mark("first_gpu_draw_end");
                                if !bench_startup {
                                    startup_perf::report_once();
                                }
                            },
                        )),
                    }
                };
                #[cfg(any(target_os = "ios", target_os = "android"))]
                let cb = eframe::egui_wgpu::Callback::new_paint_callback(
                    rect,
                    WgpuDrawProbe { bench_startup },
                );
                self.ctx.debug_painter().add(cb);
            }
            if self.bench_startup {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                // Trigger deferred startup (Wayland DnD, updater, process monitor) on frame 1.
                self.ctx.request_repaint();
            }
        }
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.state.processes.shutdown();
        let _ = self.state.dictation.stop_all();
        dictation::flush_output_mute();
        self.state.shutdown_browser();
        self.wayland_dnd_guard = None;
        if self.bench_startup {
            startup_perf::mark("first_frame_swapped_exit");
            startup_perf::report_once();
            return;
        }
        if !self.is_scripted() {
            self.health.close();
        }
        self.save_session();
        crash::finish();
    }
}

struct CliArgs {
    url: Option<String>,
    deep_link: Option<String>,
    password: Option<String>,
    theme: Option<ThemeKind>,
    titlebar: Option<TitlebarStyle>,
    size: Option<[f32; 2]>,
    bench: bool,
    /// Cases to run (empty = all).
    bench_scale: Option<String>,
    bench_startup: bool,
    renderer: Option<eframe::Renderer>,
    test_daemon: bool,
    no_builtin_plugins: bool,
    aot_plugins: bool,
}

fn parse_args() -> CliArgs {
    parse_args_from(std::env::args().skip(1))
}

fn parse_args_from(iter: impl IntoIterator<Item = String>) -> CliArgs {
    let mut url = std::env::var("PASEO_DAEMON_URL").ok();
    let mut deep_link = None;
    let mut password = std::env::var("PASEO_DAEMON_PASSWORD").ok();
    let mut theme = None;
    let mut titlebar = None;
    let mut size = None;
    let mut bench = false;
    let mut bench_scale = None;
    let mut bench_startup = false;
    let mut renderer = None;
    let mut test_daemon = false;
    let mut no_builtin_plugins = std::env::var("HEXU_UI_NO_BUILTIN_PLUGINS")
        .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
    let mut aot_plugins = std::env::var("HEXU_UI_AOT_PLUGINS")
        .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"));

    let mut args = iter.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => {
                if let Some(v) = args.next() {
                    url = Some(v);
                }
            }
            "--open-url" => {
                if let Some(v) = args.next() {
                    deep_link = Some(v);
                }
            }
            "--password" => {
                password = args.next();
            }
            "--theme" => {
                if let Some(v) = args.next()
                    && let Some(t) = ThemeKind::from_name(&v)
                {
                    theme = Some(t);
                }
            }
            "--titlebar" => {
                if let Some(v) = args.next()
                    && let Some(style) = TitlebarStyle::from_name(&v)
                {
                    titlebar = Some(style);
                }
            }
            "--size" => {
                if let Some(v) = args.next()
                    && let Some((w, h)) = v.split_once('x')
                    && let (Ok(wf), Ok(hf)) = (w.parse::<f32>(), h.parse::<f32>())
                {
                    size = Some([wf, hf]);
                }
            }
            "--bench" => bench = true,
            "--bench-scale" => {
                bench_scale = Some(args.next_if(|v| !v.starts_with("--")).unwrap_or_default());
            }
            #[cfg(feature = "bench")]
            "--bench-interactions" => {
                bench::interactions::run();
                std::process::exit(0);
            }
            #[cfg(feature = "bench")]
            "--bench-voice" => {
                bench::voice::run(&args.next().expect("--bench-voice needs the file of voice-command-bench.mts"));
                std::process::exit(0);
            }
            #[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
            "--bench-dictation-bias" => {
                dictation::context_bias::run_bench_cli(
                    &args
                        .next()
                        .expect("--bench-dictation-bias needs a corpus JSON path"),
                );
                std::process::exit(0);
            }
            #[cfg(feature = "bench")]
            "--bench-render" => {
                bench::render::run();
                std::process::exit(0);
            }
            #[cfg(feature = "bench")]
            "--bench-digest" => {
                bench::digest();
                std::process::exit(0);
            }
            "--bench-skills" => {
                let workspace = args.next_if(|v| !v.starts_with("--")).map(PathBuf::from);
                skills::bench_cli(workspace.as_deref());
                std::process::exit(0);
            }
            "--bench-startup" | "--bench-startup-json" => bench_startup = true,
            "--renderer" => {
                if let Some(v) = args.next() {
                    renderer = match v.to_ascii_lowercase().as_str() {
                        #[cfg(not(any(target_os = "ios", target_os = "android")))]
                        "glow" | "gl" | "opengl" => Some(eframe::Renderer::Glow),
                        "wgpu" | "vulkan" => Some(eframe::Renderer::Wgpu),
                        _ => None,
                    };
                }
            }
            "--test-daemon" => test_daemon = true,
            "--no-builtin-plugins" | "--disable-builtin-plugins" => no_builtin_plugins = true,
            "--aot-plugins" => aot_plugins = true,
            "--version" => {
                println!("hexu-ui {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            // Ignored, it would open a window on the user's daemon that alerts and never exits.
            flag if flag.starts_with("--bench") => {
                eprintln!("This build has no {flag}. Some benchmarks need --features bench.");
                std::process::exit(2);
            }
            candidate if deep_link.is_none() && deep_link::looks_like_deep_link(candidate) => {
                deep_link = Some(candidate.to_owned());
            }
            _ => {}
        }
    }

    CliArgs {
        url,
        deep_link,
        password,
        theme,
        titlebar,
        size,
        bench,
        bench_scale,
        bench_startup,
        renderer,
        test_daemon,
        no_builtin_plugins,
        aot_plugins,
    }
}

/// Smoke-tests the live Paseo daemon WebSocket handshake, agent listing, and provider snapshot.
fn run_daemon_smoke_test(url: String, password: Option<String>) {
    let ctx = egui::Context::default();
    let handle = spawn_daemon_client(url.clone(), password, ctx, None);
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    let mut connected = None;
    let mut agents_count = None;
    let mut providers_count = None;
    let mut plugins_count = None;
    let mut subs_count = None;
    let mut aliases_count = None;

    while Instant::now() < deadline {
        if let Ok(ev) = handle.event_rx.recv_timeout(std::time::Duration::from_millis(100)) {
            match ev {
                client::DaemonEvent::Connected(info) => {
                    println!(
                        "Connected: host={} version={} serverId={}",
                        info.hostname, info.version, info.server_id
                    );
                    connected = Some(info);
                }
                client::DaemonEvent::AgentsSnapshot(list) => {
                    println!("Agents received: {}", list.len());
                    agents_count = Some(list.len());
                }
                client::DaemonEvent::ProvidersSnapshot(list) => {
                    println!("Providers received: {}", list.len());
                    providers_count = Some(list.len());
                }
                client::DaemonEvent::PluginsListed(list) => {
                    let names: Vec<_> = list
                        .iter()
                        .filter(|p| p.status == "running")
                        .map(|p| p.id.as_str())
                        .collect();
                    println!("Running plugins ({}): {}", names.len(), names.join(", "));
                    plugins_count = Some(list.len());
                }
                client::DaemonEvent::PluginRpcResponse {
                    plugin_id,
                    method,
                    output,
                    ..
                } => {
                    if crate::plugins::canonical_plugin_id(&plugin_id) == "subscriptions" && method == "subscriptions.state" {
                        let n = output
                            .get("accounts")
                            .and_then(|a| a.as_array())
                            .map_or(0, Vec::len);
                        println!("subscriptions accounts loaded: {n}");
                        subs_count = Some(n);
                    } else if crate::plugins::canonical_plugin_id(&plugin_id) == "alias" && method == "settings.aliases.read" {
                        let n = output
                            .get("values")
                            .and_then(|v| v.get("aliases"))
                            .and_then(|a| a.as_object())
                            .map_or(0, serde_json::Map::len);
                        println!("alias aliases loaded: {n}");
                        aliases_count = Some(n);
                    }
                }
                client::DaemonEvent::Disconnected { reason } => {
                    eprintln!("Disconnected: {reason}");
                    std::process::exit(1);
                }
                _ => {}
            }
            if connected.is_some()
                && agents_count.is_some()
                && providers_count.is_some()
                && plugins_count.is_some()
                && subs_count.is_some()
                && aliases_count.is_some()
            {
                println!("Live daemon + plugins smoke test PASSED.");
                return;
            }
        }
    }
    println!(
        "Smoke test summary: connected={} agents={:?} providers={:?} plugins={:?} subs={:?} aliases={:?}",
        connected.is_some(),
        agents_count,
        providers_count,
        plugins_count,
        subs_count,
        aliases_count
    );
    if connected.is_none() {
        std::process::exit(1);
    }
}

/// Headless UI frame-time microbenchmark (raw CPU before VSync).
fn run_headless_bench(bench_theme: ThemeKind) {
    let ctx = egui::Context::default();
    egui_extras::install_image_loaders(&ctx);
    fastframe_icons::install::<Icon>(&ctx);
    fastframe_icons::install::<FileIcon>(&ctx);
    let mut fonts = fastframe_fonts::FontSetup::default()
        .primary(fastframe_fonts::Primary::Inter)
        .system_fallbacks(false)
        .definitions();
    mono_font::add_to(&mut fonts, mono_font::INCLUDED);
    let text_rendering = fastframe_text::detect();
    text_rendering.apply_to(&mut fonts);
    ctx.set_fonts(fonts);
    theme::apply_theme(&ctx, bench_theme, &text_rendering);

    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        bench_theme,
        text_rendering,
        None,
        AppConfig::default(),
    );
    // Seed realistic synthetic workspace + conversation for benchmarking
    for i in 0..12 {
        let snap = protocol::AgentSnapshot {
            id: format!("agent-{i}"),
            provider: "claude".into(),
            cwd: format!("/home/user/projects/repo-{}", i % 3),
            model: Some("claude-sonnet-4-5".into()),
            status: if i == 0 { "running".into() } else { "idle".into() },
            title: Some(format!("Refactor native UI pipeline #{i}")),
            updated_at: Some("2026-12-27T02:50:00Z".into()),
            ..Default::default()
        };
        state.agents.insert(
            snap.id.clone(),
            state::AgentEntry::from_snapshot(snap, None),
        );
    }
    state.rebuild_sorted_agents();
    state.select_agent("agent-0".into());
    if let Some(tl) = state.timelines.get_mut("agent-0") {
        tl.loaded = true;
        tl.push_item(
            protocol::TimelineItem::UserMessage {
                text: "Optimize the renderer for sub-millisecond frame times.".into(),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2026-12-27T02:50:00Z",
            None,
        );
        tl.push_item(
            protocol::TimelineItem::AssistantMessage {
                text: "## Optimization Summary\n\n- Pre-parsed **cached markdown** blocks\n- Lock-free `crossbeam-channel` event queue\n- VSync capped at desktop refresh rate\n\n```rust\nlet fps = 1_000_000.0 / frame_us;\n```"
                    .into(),
                message_id: None,
            },
            "2026-12-27T02:50:05Z",
            None,
        );
    }

    let raw_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 820.0),
        )),
        ..Default::default()
    };

    // Warmup
    for _ in 0..50 {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut state);
        frame.textures_delta.clear();
    }

    let iters = 10_000;
    let mut prims_count = 0usize;
    let mut retained_hits = 0usize;
    let start = Instant::now();
    for _ in 0..iters {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut state);
        prims_count = frame.primitives.len();
        retained_hits += usize::from(frame.retained_hit);
        frame.textures_delta.clear();
    }
    let elapsed = start.elapsed();
    let per_frame_us = (elapsed.as_secs_f64() * 1e6) / iters as f64;
    let theoretical_fps = 1_000_000.0 / per_frame_us;
    println!("hexu-ui headless full-frame benchmark (layout + paint + tessellate -> &[ClippedPrimitive]):");
    println!("  default (12 agents, 1 running, markdown+code):");
    println!("    retained path: {per_frame_us:.3} µs/frame ({theoretical_fps:.0} FPS, {prims_count} prims, {retained_hits}/{iters} retained)");
    println!("    hud ema_cpu:   {:.3} µs/frame ({:.0} HUD FPS)", state.frame_stats.ema_cpu_us, state.frame_stats.theoretical_fps());

    // Also measure via ctx.run_ui + ctx.tessellate (eframe immediate-mode integration path)
    let eframe_iters = 1000;
    let mut ui_total = std::time::Duration::ZERO;
    let mut tess_total = std::time::Duration::ZERO;
    let mut shapes_count = 0usize;
    let mut eframe_prims = 0usize;
    for _ in 0..eframe_iters {
        let t0 = Instant::now();
        let mut out = ctx.run_ui(raw_input.clone(), |ui| ui::render_app(ui, &mut state));
        let t1 = Instant::now();
        let shapes = std::mem::take(&mut out.shapes);
        shapes_count = shapes.len();
        let prims = ctx.tessellate(shapes, out.pixels_per_point);
        eframe_prims = prims.len();
        let t2 = Instant::now();
        out.textures_delta.clear();
        ui_total += t1 - t0;
        tess_total += t2 - t1;
    }
    let ui_us = (ui_total.as_secs_f64() * 1e6) / eframe_iters as f64;
    let tess_us = (tess_total.as_secs_f64() * 1e6) / eframe_iters as f64;
    println!("    eframe path:   {:.2} µs/frame ({:.0} FPS; run_ui={ui_us:.2} µs [{shapes_count} shapes], tess={tess_us:.2} µs [{eframe_prims} prims], app_ema={:.2} µs)",
        ui_us + tess_us, 1e6 / (ui_us + tess_us), state.frame_stats.ema_cpu_us);

    // Measure empty egui frame floor on the same Context
    let empty_start = Instant::now();
    for _ in 0..eframe_iters {
        let mut out = ctx.run_ui(raw_input.clone(), |_ui| {});
        let shapes = std::mem::take(&mut out.shapes);
        let _ = ctx.tessellate(shapes, out.pixels_per_point);
        out.textures_delta.clear();
    }
    let empty_us = (empty_start.elapsed().as_secs_f64() * 1e6) / eframe_iters as f64;
    println!("    egui empty floor: {empty_us:.2} µs/frame");

    // Heavy realistic workload: 120 agents + 80 timeline rows (markdown, code, tool calls)
    let mut heavy = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        bench_theme,
        text_rendering,
        None,
        AppConfig::default(),
    );
    for i in 0..120 {
        let snap = protocol::AgentSnapshot {
            id: format!("agent-{i}"),
            provider: match i % 4 {
                0 => "claude",
                1 => "codex",
                2 => "antigravity",
                _ => "opencode",
            }
            .into(),
            cwd: format!("/home/user/projects/repo-{}", i % 12),
            model: Some("claude-sonnet-4-5".into()),
            status: if i < 3 { "running".into() } else { "idle".into() },
            title: Some(format!("Implement subsystem optimization pass #{i}")),
            updated_at: Some("2026-12-27T02:50:00Z".into()),
            ..Default::default()
        };
        heavy.agents.insert(
            snap.id.clone(),
            state::AgentEntry::from_snapshot(snap, None),
        );
    }
    heavy.rebuild_sorted_agents();
    heavy.select_agent("agent-0".into());
    if let Some(tl) = heavy.timelines.get_mut("agent-0") {
        tl.loaded = true;
        for turn in 0..20 {
            tl.push_item(
                protocol::TimelineItem::UserMessage {
                    text: format!("Turn {turn}: investigate performance bottlenecks across sidebar, timeline, and tessellation."),
                    message_id: None,
                    client_message_id: None,
                    images: Vec::new(),
                },
                "2026-12-27T02:50:00Z",
                None,
            );
            for call in 0..3 {
                tl.push_item(
                    protocol::TimelineItem::ToolCall {
                        name: if call == 0 { "Bash".into() } else { "Edit".into() },
                        call_id: format!("call-{turn}-{call}"),
                        status: "completed".into(),
                        mcp: None,
                        detail: Some(protocol::ToolCallDetail {
                            kind: if call == 0 { "shell".into() } else { "edit".into() },
                            command: (call == 0).then(|| "cargo test --release".into()),
                            file_path: (call != 0).then(|| format!("/home/user/projects/repo-0/src/mod_{call}.rs")),
                            unified_diff: (call != 0).then(|| "@@ -1,2 +1,3 @@\n-let old = 1;\n+let new = 2;\n+let fast = true;\n".into()),
                            ..Default::default()
                        }),
                        error: None,
                        metadata: None,
                    },
                    "2026-12-27T02:50:02Z",
                    None,
                );
            }
            tl.push_item(
                protocol::TimelineItem::AssistantMessage {
                    text: format!("### Turn {turn} Findings\n\n- Cached **galley** layouts and `TextureId` lookups\n- Reduced per-frame allocations in sidebar and timeline\n\n```rust\npub fn fast_path(n: usize) -> usize {{ n * 2 }}\n```"),
                    message_id: None,
                },
                "2026-12-27T02:50:05Z",
                None,
            );
        }
    }
    for _ in 0..20 {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut heavy);
        frame.textures_delta.clear();
    }
    let heavy_ret_iters = 10_000;
    let mut h_ret_hits = 0usize;
    let mut h_prims = 0usize;
    let h_ret_start = Instant::now();
    for _ in 0..heavy_ret_iters {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut heavy);
        h_prims = frame.primitives.len();
        h_ret_hits += usize::from(frame.retained_hit);
        frame.textures_delta.clear();
    }
    let h_ret_us = (h_ret_start.elapsed().as_secs_f64() * 1e6) / heavy_ret_iters as f64;
    let heavy_iters = 500;
    let mut h_ui = std::time::Duration::ZERO;
    let mut h_tess = std::time::Duration::ZERO;
    for _ in 0..heavy_iters {
        let t0 = Instant::now();
        let mut out = ctx.run_ui(raw_input.clone(), |ui| ui::render_app(ui, &mut heavy));
        let t1 = Instant::now();
        let shapes = std::mem::take(&mut out.shapes);
        let _ = ctx.tessellate(shapes, out.pixels_per_point);
        let t2 = Instant::now();
        out.textures_delta.clear();
        h_ui += t1 - t0;
        h_tess += t2 - t1;
    }
    let h_ui_us = (h_ui.as_secs_f64() * 1e6) / heavy_iters as f64;
    let h_tess_us = (h_tess.as_secs_f64() * 1e6) / heavy_iters as f64;
    println!("  heavy workload (120 agents, 100 timeline rows):");
    println!("    retained path: {h_ret_us:.3} µs/frame ({:.0} FPS, {h_prims} prims, {h_ret_hits}/{heavy_ret_iters} retained)", 1e6 / h_ret_us);
    println!("    eframe path:   {:.2} µs/frame ({:.0} FPS; run_ui={h_ui_us:.2} µs, tess={h_tess_us:.2} µs)", h_ui_us + h_tess_us, 1e6 / (h_ui_us + h_tess_us));

    // Heavy Kanban board workload (120 agents across 4 lanes + details sidebar)
    heavy.open_view(state::ActiveView::Tasks);
    for _ in 0..20 {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut heavy);
        frame.textures_delta.clear();
    }
    let mut k_ret_hits = 0usize;
    let mut k_prims = 0usize;
    let k_ret_start = Instant::now();
    for _ in 0..heavy_ret_iters {
        let mut frame = render_cache::render_frame(&ctx, raw_input.clone(), &mut heavy);
        k_prims = frame.primitives.len();
        k_ret_hits += usize::from(frame.retained_hit);
        frame.textures_delta.clear();
    }
    let k_ret_us = (k_ret_start.elapsed().as_secs_f64() * 1e6) / heavy_ret_iters as f64;
    let mut k_ui = std::time::Duration::ZERO;
    let mut k_tess = std::time::Duration::ZERO;
    for _ in 0..heavy_iters {
        let t0 = Instant::now();
        let mut out = ctx.run_ui(raw_input.clone(), |ui| ui::render_app(ui, &mut heavy));
        let t1 = Instant::now();
        let shapes = std::mem::take(&mut out.shapes);
        let _ = ctx.tessellate(shapes, out.pixels_per_point);
        let t2 = Instant::now();
        out.textures_delta.clear();
        k_ui += t1 - t0;
        k_tess += t2 - t1;
    }
    let k_ui_us = (k_ui.as_secs_f64() * 1e6) / heavy_iters as f64;
    let k_tess_us = (k_tess.as_secs_f64() * 1e6) / heavy_iters as f64;
    println!("  heavy Kanban board (120 agents, 4 lanes + details):");
    println!("    retained path: {k_ret_us:.3} µs/frame ({:.0} FPS, {k_prims} prims, {k_ret_hits}/{heavy_ret_iters} retained)", 1e6 / k_ret_us);
    println!("    eframe path:   {:.2} µs/frame ({:.0} FPS; run_ui={k_ui_us:.2} µs, tess={k_tess_us:.2} µs)", k_ui_us + k_tess_us, 1e6 / (k_ui_us + k_tess_us));

    // Interactive/dirty frames (pointer moves every frame)
    heavy.open_view(state::ActiveView::Conversation);
    let mut i_ui = std::time::Duration::ZERO;
    let mut i_tess = std::time::Duration::ZERO;
    for step in 0..heavy_iters {
        let mut inp = raw_input.clone();
        inp.events.push(egui::Event::PointerMoved(egui::pos2(
            400.0 + (step % 200) as f32,
            300.0,
        )));
        let t0 = Instant::now();
        let mut out = ctx.run_ui(inp, |ui| ui::render_app(ui, &mut heavy));
        let t1 = Instant::now();
        let shapes = std::mem::take(&mut out.shapes);
        let _ = ctx.tessellate(shapes, out.pixels_per_point);
        let t2 = Instant::now();
        out.textures_delta.clear();
        i_ui += t1 - t0;
        i_tess += t2 - t1;
    }
    let i_ui_us = (i_ui.as_secs_f64() * 1e6) / heavy_iters as f64;
    let i_tess_us = (i_tess.as_secs_f64() * 1e6) / heavy_iters as f64;
    println!("  interactive heavy timeline (pointer moves every frame):");
    println!("    cache-bypassed: {:.2} µs/frame ({:.0} FPS; run_ui={i_ui_us:.2} µs, tess={i_tess_us:.2} µs)", i_ui_us + i_tess_us, 1e6 / (i_ui_us + i_tess_us));

    // Frames in which everything moves, against the same frames without motion
    for (what, animate) in [("still", false), ("moving", true)] {
        heavy.config.animate_interface = animate;
        let mut time = 5.0;
        let mut run = |heavy: &mut AppState| {
            time += 1.0 / 240.0;
            let input = egui::RawInput { time: Some(time), ..raw_input.clone() };
            let start = Instant::now();
            let mut out = ctx.run_ui(input, |ui| ui::render_app(ui, heavy));
            let _ = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            out.textures_delta.clear();
            (start.elapsed(), motion::is_moving())
        };
        let mut slide = (std::time::Duration::ZERO, 0);
        let mut curtain = (std::time::Duration::ZERO, 0);
        for round in 0..20 {
            heavy.show_left_sidebar = round % 2 == 1;
            for _ in 0..24 {
                let (took, moves) = run(&mut heavy);
                assert!(animate || !moves);
                slide = (slide.0 + took, slide.1 + 1);
            }
        }
        for round in 0..20 {
            let theme = if round % 2 == 0 { ThemeKind::Midnight } else { ThemeKind::PaseoDark };
            heavy.preview_theme(&ctx, theme);
            for _ in 0..24 {
                curtain = (curtain.0 + run(&mut heavy).0, curtain.1 + 1);
            }
            for _ in 0..80 {
                run(&mut heavy);
            }
        }
        let each = |(total, frames): (std::time::Duration, u32)| (total / frames).as_secs_f64() * 1e6;
        println!("    {what}: panel slide {:.2} µs/frame, theme change {:.2} µs/frame", each(slide), each(curtain));
    }
    heavy.restore_theme_preview(&ctx);
    heavy.config.animate_interface = true;

    // Settled interactive pointer movement across timeline canvas (non-hover transitions)
    for w in 0..25 {
        let mut inp = raw_input.clone();
        inp.time = Some(10.0 + w as f64 * 0.1);
        inp.events.push(egui::Event::PointerMoved(egui::pos2(400.0, 300.0)));
        let mut frame = render_cache::render_frame(&ctx, inp, &mut heavy);
        frame.textures_delta.clear();
    }
    let mut i_ret_hits = 0usize;
    let i_ret_start = Instant::now();
    for step in 0..heavy_ret_iters {
        let mut inp = raw_input.clone();
        inp.time = Some(12.5 + step as f64 * 0.0001);
        inp.events.push(egui::Event::PointerMoved(egui::pos2(
            400.0 + (step % 200) as f32,
            300.0,
        )));
        let mut frame = render_cache::render_frame(&ctx, inp, &mut heavy);
        i_ret_hits += usize::from(frame.retained_hit);
        frame.textures_delta.clear();
    }
    let i_ret_us = (i_ret_start.elapsed().as_secs_f64() * 1e6) / heavy_ret_iters as f64;
    println!("    retained move:  {i_ret_us:.3} µs/frame ({:.0} FPS, {i_ret_hits}/{heavy_ret_iters} retained)", 1e6 / i_ret_us);
}

/// Whether this process is steered by `HEXU_UI_SCRIPT` (benchmarks and PGO sessions).
fn is_scripted_env() -> bool {
    cfg!(feature = "bench") && std::env::var_os("HEXU_UI_SCRIPT").is_some()
}

/// Self-updates and rollback guards stay off during startup benchmarks and scripted sessions so
/// they never contact GitHub, overwrite the profiled binary on disk, or exec out of the script.
const fn background_updates_enabled(bench_startup: bool, scripted: bool) -> bool {
    !bench_startup && !scripted
}

/// Starts on what the GPU needs apart from the window, which takes about as long as the window.
/// Call it before the first thread starts.
#[cfg(target_os = "linux")]
fn start_gpu(
    config: &mut eframe::egui_wgpu::WgpuConfiguration,
    renderer: Option<eframe::Renderer>,
) -> Option<eframe::egui_wgpu::early::EarlySetup> {
    use eframe::egui_wgpu::{RendererOptions, depth_format_from_bits, early};
    if renderer.unwrap_or_default() != eframe::Renderer::Wgpu {
        return None;
    }
    // As `eframe` makes them of these options.
    let window = eframe::NativeOptions::default();
    let options = RendererOptions {
        msaa_samples: window.multisampling.into(),
        depth_stencil_format: depth_format_from_bits(window.depth_buffer, window.stencil_buffer),
        dithering: window.dithering,
        ..RendererOptions::default()
    };
    vulkan_drivers::leave_out_software();
    early::on_step(startup_perf::mark);
    config.early = early::EarlySetup::start(config, options, vulkan_drivers::allow_all);
    if config.early.is_none() {
        vulkan_drivers::allow_all();
    }
    config.early.clone()
}

pub fn run_native() -> eframe::Result {
    #[cfg(feature = "wasm-plugins")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--wasm-plugin")) {
        return plugin_wasm::preview(std::env::args_os().nth(2));
    }
    if std::env::args().nth(1).as_deref() == Some("--plugin-slot-schema") {
        println!("{:#}", plugin_slots::schema());
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    macos_appkit::install();
    #[cfg(target_os = "macos")]
    host::add_homebrew_to_path();
    // A hexu-ui in a Flatpak starts the first two on the computer itself.
    #[cfg(target_os = "linux")]
    match std::env::args().nth(1).as_deref() {
        Some("host-processes") => {
            processes::serve_samples();
            return Ok(());
        }
        Some("--manager-log") => {
            manager::request_log::print(std::env::args().nth(2).as_deref() == Some("--json"));
            return Ok(());
        }
        Some("host-end") => {
            processes::end_listed(std::env::args().skip(2));
            return Ok(());
        }
        Some("desktop-files") => {
            let folder = std::env::args_os().nth(2).unwrap_or_else(|| ".".into());
            let mut args = std::env::args_os().skip(3);
            let result = host::write_desktop_files(std::path::Path::new(&folder)).and_then(|()| {
                if let (Some(executable), Some(share)) = (args.next(), args.next()) {
                    self_install::register_linux_desktop(
                        std::path::Path::new(&executable),
                        std::path::Path::new(&share),
                        true,
                    )?;
                }
                Ok(())
            });
            if let Err(error) = result {
                eprintln!("hexu-ui: {}: {error}", folder.display());
                std::process::exit(1);
            }
            return Ok(());
        }
        _ => {}
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if std::env::args().nth(1).as_deref() == Some("tabbar") {
        if let Err(err) = tabbar::cli(&std::env::args().skip(2).collect::<Vec<_>>()) {
            eprintln!("hexu-ui tabbar: {err}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args_os().nth(1).is_some_and(|arg| arg == known_good::GUARD) {
        env_logger::init();
        if let Err(err) = known_good::run_guard(std::env::args_os().skip(2)) {
            log::error!("could not go back to an earlier version: {err}");
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(windows)]
    update::wait_for_previous();
    startup_perf::init_at_main();
    env_logger::init();
    #[cfg(hexu_ui_keyboard_libraries)]
    host::load_keyboard_libraries();
    perf::boost_ui_thread_priority();
    startup_perf::mark("after_env_logger");
    let args = parse_args();
    if let Some(ui) = session::state_dir() {
        from_tpui::adopt(&ui);
    }
    let mut config = AppConfig::load_fast();
    startup_perf::mark("after_config_and_args");
    if args.no_builtin_plugins {
        config.builtin_plugin_uis.enabled = false;
    }
    if args.aot_plugins {
        config.experimental_aot_plugins = true;
    }
    if let Some(style) = args.titlebar {
        config.titlebar_style = style;
    }
    let url = args.url.unwrap_or_else(|| config.daemon_url.clone());
    let theme = args.theme.unwrap_or(config.theme);
    let drawn = config.startup_theme(theme);

    if args.bench {
        run_headless_bench(args.theme.unwrap_or(ThemeKind::PaseoDark));
        return Ok(());
    }
    if let Some(only) = args.bench_scale {
        #[cfg(feature = "bench")]
        bench::run(&only);
        #[cfg(not(feature = "bench"))]
        eprintln!("Build with --features bench to run {only:?}");
        return Ok(());
    }
    if args.test_daemon {
        run_daemon_smoke_test(url, args.password);
        return Ok(());
    }

    let initial_deep_link = if let Some(raw_url) = args.deep_link.as_deref() {
        match deep_link::parse(raw_url) {
            Ok(parsed) => {
                if !args.bench_startup && deep_link::try_forward_to_running(raw_url) {
                    return Ok(());
                }
                Some(parsed)
            }
            Err(err) => {
                log::warn!("ignoring invalid deep link argument: {err}");
                None
            }
        }
    } else {
        None
    };

    connection::require_ui_services()
        .map_err(|reason| eframe::Error::AppCreation(std::io::Error::other(reason).into()))?;

    // Before the drivers run, as a crash in them is one of the update.
    if background_updates_enabled(args.bench_startup, is_scripted_env()) {
        known_good::begin();
    }
    // Default wgpu setup probes both PRIMARY (Vulkan/Metal/DX12) and GL, dlopening EGL/Mesa
    // unnecessarily. Prefer PRIMARY directly unless `WGPU_BACKEND` overrides it.
    let mut wgpu_setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    wgpu_setup.instance_descriptor.backends =
        eframe::wgpu::Backends::from_env().unwrap_or(eframe::wgpu::Backends::PRIMARY);
    // Its checks need pipelines of their own, for draws that nothing here makes.
    wgpu_setup.instance_descriptor.flags.remove(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL);
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        let base_desc = std::sync::Arc::clone(&wgpu_setup.device_descriptor);
        wgpu_setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut desc = base_desc(adapter);
            #[cfg(target_os = "linux")]
            if adapter
                .features()
                .contains(eframe::wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF)
            {
                desc.required_features |= eframe::wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
            }
            #[cfg(target_os = "windows")]
            if adapter
                .features()
                .contains(eframe::wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32)
            {
                desc.required_features |= eframe::wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32;
            }
            desc
        });
    }
    let default_wgpu = eframe::egui_wgpu::WgpuConfiguration::default();
    #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(wgpu_setup),
        surface: with_vsync(default_wgpu.surface, config.vsync),
        ..default_wgpu
    };
    #[cfg(target_os = "linux")]
    let early_gpu = start_gpu(&mut wgpu_options, args.renderer);
    #[cfg(target_os = "linux")]
    io_throttle::recover_at_start();

    if let Some(dir) = session::state_dir().filter(|_| config.builtin_plugin_uis.use_bug_reports()) {
        crash::install(&dir);
    }
    startup_perf::mark("after_crash_log");
    let session = session::state_dir().map(|dir| {
        let session = Session::load(&dir);
        (dir, session)
    });
    startup_perf::mark("after_session_load");
    let window = session.as_ref().map(|(_, s)| s.window).unwrap_or_default();
    let preload = StartupPreload::spawn(url.clone(), &config, drawn, window.pixels_per_point.clamp(0.2, 16.0));
    let inner = args.size.or(window.size).unwrap_or([1280.0, 820.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id(host::app_id())
        .with_title(ui::APP_TITLE)
        .with_inner_size(inner)
        .with_min_inner_size([640.0, 440.0])
        .with_maximized(args.size.is_none() && window.maximized)
        .with_fullscreen(args.size.is_none() && window.fullscreen)
        // Custom titlebars and classic Windows themes (2000, XP Luna) draw their own window chrome.
        .with_decorations(ui::titlebar::uses_native_decorations(drawn, config.titlebar_style))
        // A restart does not take the keyboard from another window.
        .with_active(update::takeover().is_none() || window.focused);
    // Wayland ignores client-supplied window icons (`winit` uses `.desktop` `app_id`).
    let is_wayland = cfg!(target_os = "linux")
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    if !is_wayland {
        if let Some(position) = window.position.filter(|_| args.size.is_none()) {
            viewport = viewport.with_position(position);
        }
        viewport = viewport.with_icon(Arc::new(icon_data::app_icon()));
    }
    startup_perf::mark("after_app_icon");

    let options = eframe::NativeOptions {
        renderer: args.renderer.unwrap_or_default(),
        wgpu_options,
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: config.vsync,
            ..Default::default()
        },
        viewport,
        #[cfg(windows)]
        window_builder: (args.size.is_none() && window.size.is_none() && window.position.is_none()
            && !window.maximized && !window.fullscreen)
            .then(|| Box::new(host::fit_initial_window) as eframe::WindowBuilderHook),
        clipboard_shortcuts: false,
        ..Default::default()
    };

    // Before each frame the driver is called some 40 times, and `wgpu` checks all draws.
    #[cfg(target_os = "linux")]
    eframe::egui_wgpu::winit::use_thread(perf::promote_ui_thread_realtime, wayland_dnd::commit_window);
    // To compare with what is drawn when only the parts that changed are.
    if std::env::var_os("HEXU_UI_DAMAGE").is_some_and(|v| v == "0") {
        eframe::egui_wgpu::winit::draw_whole(true);
    }

    let bench_startup = args.bench_startup;
    #[cfg(target_os = "linux")]
    let default_renderer = args.renderer.is_none();
    let result = eframe::run_native(
        ui::APP_TITLE,
        options,
        Box::new(move |cc| {
            Ok(Box::new(HexuApp::new(
                cc,
                url,
                args.password,
                theme,
                config,
                session,
                preload,
                bench_startup,
                initial_deep_link,
            )))
        }),
    );
    #[cfg(target_os = "linux")]
    if let (Err(_), Some(early)) = (&result, early_gpu) {
        early.cancel();
    }
    // A computer without a driver for Vulkan may have one for OpenGL. Only a new process can open a
    // window again.
    #[cfg(target_os = "linux")]
    if default_renderer && matches!(result, Err(eframe::Error::Wgpu(_))) {
        if let Ok(exe) = std::env::current_exe() {
            let mut command = std::process::Command::new(exe);
            command.args(std::env::args_os().skip(1)).args(["--renderer", "glow"]);
            let error = std::os::unix::process::CommandExt::exec(&mut command);
            log::error!("could not start again with OpenGL: {error}");
        }
    }
    result
}

#[cfg(test)]
mod vsync_tests {
    use super::{vsync_surface_update, with_vsync};
    use eframe::{egui_wgpu::SurfaceConfig, wgpu::PresentMode};

    #[test]
    fn vsync_is_on_unless_turned_off_and_changes_only_the_present_mode() {
        let old: crate::config::AppConfig = serde_json::from_str("{}").expect("an old config");
        assert!(old.vsync);
        let surface = SurfaceConfig::HIGH_THROUGHPUT;
        assert_eq!(with_vsync(surface, true), surface);
        let off = with_vsync(surface, false);
        assert_eq!(off, SurfaceConfig { present_mode: PresentMode::AutoNoVsync, ..surface });
        assert_eq!(with_vsync(off, true), surface);
    }

    #[test]
    fn cli_parses_positional_and_flag_deep_links() {
        for scheme in ["hexu", "paseo", "HEXU"] {
            let link = format!("{scheme}://agent/ag-1");
            let positional = super::parse_args_from([link.clone()]);
            assert_eq!(positional.deep_link.as_deref(), Some(link.as_str()));

            let flagged = super::parse_args_from(["--open-url".to_owned(), link.clone()]);
            assert_eq!(flagged.deep_link.as_deref(), Some(link.as_str()));
        }

        let unrelated = super::parse_args_from(["https://example.com".to_owned()]);
        assert_eq!(unrelated.deep_link, None);
    }

    #[test]
    fn toggling_vsync_updates_surface_config_on_the_same_frame() {
        let mut surface = Some(SurfaceConfig::LOW_LATENCY);
        assert_eq!(vsync_surface_update(surface, true), None);

        // User toggles VSync off during render_app -> update applies before this frame paints.
        let updated = vsync_surface_update(surface, false).expect("expected surface update");
        assert_eq!(updated.present_mode, PresentMode::AutoNoVsync);
        surface = Some(updated);
        assert_eq!(vsync_surface_update(surface, false), None);

        // User toggles VSync back on -> update applies on the same frame.
        let updated = vsync_surface_update(surface, true).expect("expected surface update");
        assert_eq!(updated.present_mode, PresentMode::AutoVsync);
        assert_eq!(vsync_surface_update(None, false), None);
    }

    #[test]
    fn background_updates_disabled_during_scripted_or_startup_bench() {
        assert!(super::background_updates_enabled(false, false));
        assert!(!super::background_updates_enabled(true, false));
        assert!(!super::background_updates_enabled(false, true));
        assert!(!super::background_updates_enabled(true, true));
    }

    #[test]
    fn sync_updater_state_flags_changes_for_status_ready_version_and_skipped() {
        let (_ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        assert!(!super::sync_updater_state(&mut state, false, &None, &None, None));
        // Transition to Checking must report changed so Settings repaints immediately.
        assert!(super::sync_updater_state(
            &mut state,
            false,
            &None,
            &None,
            Some(&crate::releases::ReleaseStatus::Checking)
        ));
        assert!(state.updates_itself);
        assert_eq!(state.update_status, crate::releases::ReleaseStatus::Checking);
        // Repeating the same state does not trigger extra repaints.
        assert!(!super::sync_updater_state(
            &mut state,
            false,
            &None,
            &None,
            Some(&crate::releases::ReleaseStatus::Checking)
        ));
        // Transitioning Checking -> UpToDate must flag changed.
        assert!(super::sync_updater_state(
            &mut state,
            false,
            &None,
            &None,
            Some(&crate::releases::ReleaseStatus::UpToDate { latest: "hexu-ui-v1.2.0".into() })
        ));
        // Transitioning update_ready + update_version must flag changed.
        assert!(super::sync_updater_state(
            &mut state,
            true,
            &Some("hexu-ui-v1.2.0".into()),
            &None,
            Some(&crate::releases::ReleaseStatus::Installed { latest: "hexu-ui-v1.2.0".into() })
        ));
        assert!(state.update_ready);
        assert_eq!(state.update_version.as_deref(), Some("hexu-ui-v1.2.0"));
    }
}
} // mod native_app

#[cfg(not(target_arch = "wasm32"))]
pub use native_app::run_native;
