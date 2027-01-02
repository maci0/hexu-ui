//! Hosts the full desktop `AppState` and `ui::render_app` inside `eframe::WebRunner`.

use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::{AppConfig, TitlebarStyle};
use crate::icons::{FileIcon, Icon};
use crate::media;
use crate::mono_font;
use crate::pane;
use crate::state::AppState;
use crate::theme::{self, ThemeKind};
use crate::time::Instant;
use crate::ui;
use crate::web::GraphicsBackend;
use crate::web::demo::DemoBackend;
use crate::web::transport::LiveWsBackend;
use crate::web::url_util::{
    ViewportBucket, initial_panel_visibility_for_width, reconcile_panels_for_viewport,
};
use crate::win2k;
use crossbeam_channel::{Receiver, Sender, unbounded};
use wasm_bindgen::JsCast;

enum WebBackend {
    Demo(DemoBackend),
    Live(LiveWsBackend),
}

pub struct HexuUiWebApp {
    state: AppState,
    ctx: egui::Context,
    cmd_rx: Receiver<UiCommand>,
    event_tx: Sender<DaemonEvent>,
    backend: WebBackend,
    booted: bool,
    last_host_chrome: Option<(bool, egui::Color32)>,
    last_document_title: String,
    last_viewport_bucket: ViewportBucket,
    last_panel_visibility: (bool, bool),
}

fn initial_viewport_width() -> f32 {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(|w| w as f32)
        .unwrap_or(1280.0)
}

fn sync_host_chrome(dark: bool, bg: egui::Color32) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let mode = if dark { "dark" } else { "light" };
    let hex = format!("#{:02x}{:02x}{:02x}", bg.r(), bg.g(), bg.b());
    if let Some(root) = document.document_element() {
        let _ = root.set_attribute("data-theme", mode);
        if let Some(root_el) = root.dyn_ref::<web_sys::HtmlElement>() {
            let style = root_el.style();
            let _ = style.set_property("--bg", &hex);
            let _ = style.set_property("background-color", &hex);
            let _ = style.set_property("color-scheme", mode);
        }
    }
    if let Some(body) = document.body() {
        let _ = body.style().set_property("background-color", &hex);
    }
    if let Some(meta) = document.get_element_by_id("hexu-theme-color") {
        let _ = meta.set_attribute("content", &hex);
    }
}

fn sync_document_title(title: &str) {
    if let Some(document) = web_sys::window().and_then(|w| w.document()) {
        document.set_title(title);
    }
}

impl HexuUiWebApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        graphics: GraphicsBackend,
        initial_url: String,
        demo: bool,
        theme_kind: ThemeKind,
    ) -> Self {
        media::install_fast_image_loaders(&cc.egui_ctx);
        fastframe_icons::install::<Icon>(&cc.egui_ctx);
        fastframe_icons::install::<FileIcon>(&cc.egui_ctx);

        let text_rendering = fastframe_text::detect();
        let is_classic = theme_kind.has_classic_font();
        let mut fonts = theme::fonts_of(is_classic);
        mono_font::add_to(&mut fonts, mono_font::INCLUDED);
        if is_classic {
            win2k::text_rendering(&text_rendering).apply_to(&mut fonts);
        } else {
            text_rendering.apply_to(&mut fonts);
        }
        cc.egui_ctx.set_fonts(fonts);
        ui::accept_slow_clicks(&cc.egui_ctx);

        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let client = DaemonClientHandle { cmd_tx, event_rx };

        let mut config = AppConfig::default();
        config.daemon_url = initial_url.clone();
        config.theme = theme_kind;
        config.titlebar_style = TitlebarStyle::System;
        config.show_cpu_use = false;
        config.show_fps_hud = false;
        config.experimental_aot_plugins = false;

        let mut state = AppState::new(
            initial_url.clone(),
            None,
            theme_kind,
            text_rendering,
            Some(client),
            config,
        );
        let initial_width = initial_viewport_width();
        let initial_bucket = ViewportBucket::from_width(initial_width);
        let (show_left, show_right) = initial_panel_visibility_for_width(initial_width);
        state.show_left_sidebar = show_left;
        state.show_right_explorer = show_right;

        let initial_bare =
            !ui::titlebar::uses_native_decorations(theme_kind, state.config.titlebar_style);
        ui::titlebar::init_decorations(&cc.egui_ctx, initial_bare);
        state.sync_theme(&cc.egui_ctx);
        ui::titlebar::sync(&cc.egui_ctx, &state);

        pane::use_gpu(cc.wgpu_render_state.clone());
        state.panes = pane::Panes::for_renderer();
        if let Some(render) = &cc.wgpu_render_state {
            ui::vibe::set_target_format(&cc.egui_ctx, render.target_format);
            ui::glass::set_target_format(&cc.egui_ctx, render.target_format);
        }
        state.frame_stats.gpu = Some(graphics.detail_text());

        let backend = if demo {
            let demo_backend = DemoBackend::new();
            demo_backend.emit_bootstrap(&event_tx, &cc.egui_ctx);
            WebBackend::Demo(demo_backend)
        } else {
            let mut live = LiveWsBackend::new(initial_url, None);
            live.connect(&event_tx, &cc.egui_ctx);
            WebBackend::Live(live)
        };

        let initial_chrome = (state.palette.dark, state.palette.surface0);
        sync_host_chrome(initial_chrome.0, initial_chrome.1);
        let initial_title = state.last_window_title.clone();
        if !initial_title.is_empty() {
            sync_document_title(&initial_title);
        }

        Self {
            state,
            ctx: cc.egui_ctx.clone(),
            cmd_rx,
            event_tx,
            backend,
            booted: false,
            last_host_chrome: Some(initial_chrome),
            last_document_title: initial_title,
            last_viewport_bucket: initial_bucket,
            last_panel_visibility: (show_left, show_right),
        }
    }

    fn pump_backend(&mut self) {
        if let WebBackend::Live(live) = &mut self.backend {
            live.pump(&self.event_tx, &self.ctx);
        }
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match &mut self.backend {
                WebBackend::Demo(demo) => demo.handle_command(cmd, &self.event_tx, &self.ctx),
                WebBackend::Live(live) => live.handle_command(cmd, &self.event_tx, &self.ctx),
            }
        }
    }
}

impl eframe::App for HexuUiWebApp {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        ui::titlebar::reconcile_os_drag_input(ctx, input);
        if self.state.palette.classic_controls() {
            win2k::steer_scroll_bars(ctx, input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.pump_backend();
        if !self.booted {
            self.booted = true;
            if let WebBackend::Demo(demo) = &self.backend
                && let Some(first_id) = demo.initial_agent_id()
            {
                // Drain bootstrap snapshots first so `select_agent` resolves the active workspace
                // and Explorer context cleanly on frame 1 without an empty-state flicker.
                self.state.drain_daemon_events(&self.ctx);
                self.state.select_agent(first_id);
                self.pump_backend();
                self.state.drain_daemon_events(&self.ctx);
            }
        }
        let viewport_width = ui.ctx().content_rect().width();
        if viewport_width > 0.0 {
            self.last_viewport_bucket = reconcile_panels_for_viewport(
                self.last_viewport_bucket,
                viewport_width,
                self.last_panel_visibility.0,
                self.last_panel_visibility.1,
                &mut self.state.show_left_sidebar,
                &mut self.state.show_right_explorer,
            );
            self.last_panel_visibility = (
                self.state.show_left_sidebar,
                self.state.show_right_explorer,
            );
        }
        if self.ctx.current_pass_index() == 0 {
            let now = Instant::now()
                .duration_since(self.state.start_instant)
                .as_secs_f64();
            let previous = frame.info().cpu_usage;
            self.state
                .frame_stats
                .begin_frame(now, || None, previous, None);
        }
        ui::render_app(ui, &mut self.state);
        if viewport_width > 0.0 {
            let before = (
                self.state.show_left_sidebar,
                self.state.show_right_explorer,
            );
            self.last_viewport_bucket = reconcile_panels_for_viewport(
                self.last_viewport_bucket,
                viewport_width,
                self.last_panel_visibility.0,
                self.last_panel_visibility.1,
                &mut self.state.show_left_sidebar,
                &mut self.state.show_right_explorer,
            );
            let after = (
                self.state.show_left_sidebar,
                self.state.show_right_explorer,
            );
            self.last_panel_visibility = after;
            if after != before {
                ui.ctx().request_repaint();
            }
        }
        let chrome = (self.state.palette.dark, self.state.palette.surface0);
        if self.last_host_chrome != Some(chrome) {
            self.last_host_chrome = Some(chrome);
            sync_host_chrome(chrome.0, chrome.1);
        }
        if !self.state.last_window_title.is_empty()
            && self.last_document_title != self.state.last_window_title
        {
            self.last_document_title.clear();
            self.last_document_title
                .push_str(&self.state.last_window_title);
            sync_document_title(&self.last_document_title);
        }
        self.pump_backend();
    }
}
