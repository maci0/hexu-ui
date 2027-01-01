//! Offscreen whole frames. Keep the render pass timestamps separate from CPU time through submit.

use super::{ALLOCS, ActiveView, App, Relaxed, alone, counters, file, history, json};
use crate::frame_stats::percentiles;
use crate::state::ExplorerTab;
use eframe::{egui_wgpu::{self, damage}, wgpu};
use egui::epaint::Primitive;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::Instant;

const SIZE: [u32; 2] = [1280, 820];
const FULL_PIXELS: i64 = SIZE[0] as i64 * SIZE[1] as i64;
const STAT_RESOLVE_OFFSET: u64 = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;

struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    shown: Option<Vec<damage::Item>>,
    aperture_prefix: Option<usize>,
}

thread_local! {
    static CURTAIN_QUERIES: RefCell<Option<wgpu::QuerySet>> = const { RefCell::new(None) };
    static CURTAIN_STATS: RefCell<Option<wgpu::QuerySet>> = const { RefCell::new(None) };
    static CURTAIN_BAKED: Cell<bool> = const { Cell::new(false) };
    static CURTAIN_RETAINED: Cell<bool> = const { Cell::new(false) };
    static BYPASS_CURTAIN: Cell<bool> = const { Cell::new(false) };
    static CURTAIN_REVEAL: Cell<bool> = const { Cell::new(false) };
    static CURTAIN_REQUESTED: Cell<bool> = const { Cell::new(false) };
    static ASSUME_OPAQUE_CURTAIN: Cell<bool> = const { Cell::new(false) };
    static OPAQUE_APERTURE: RefCell<Option<(egui::Rect, egui::PaintCallback)>> = const { RefCell::new(None) };
    static CURTAIN_PROFILE: Cell<Option<[u64; 5]>> = const { Cell::new(None) };
}

pub(crate) enum CurtainPhase {
    Atlas,
    Capture,
    Batch,
    Upload,
    Draw,
}

pub(crate) fn profile_curtain<T>(phase: CurtainPhase, work: impl FnOnce() -> T) -> T {
    let start = CURTAIN_PROFILE.get().is_some().then(Instant::now);
    let output = work();
    if let Some(start) = start {
        CURTAIN_PROFILE.update(|profile| profile.map(|mut totals| {
            totals[phase as usize] += start.elapsed().as_nanos() as u64;
            totals
        }));
    }
    output
}

pub(crate) fn record_opaque_aperture(window: egui::Rect, marker: &egui::Shape) {
    if ASSUME_OPAQUE_CURTAIN.get() && let egui::Shape::Callback(callback) = marker
    {
        OPAQUE_APERTURE.set(Some((window, callback.clone())));
    }
}

fn clip_opaque_aperture(shapes: &mut [egui::epaint::ClippedShape]) -> bool {
    let Some((window, marker)) = OPAQUE_APERTURE.take() else { return false };
    let Some(start) = shapes.iter().position(|entry| {
        matches!(&entry.shape, egui::Shape::Callback(callback) if Arc::ptr_eq(&callback.callback, &marker.callback))
    }) else { return false };
    for entry in &mut shapes[..start] {
        entry.clip_rect = entry.clip_rect.intersect(window);
    }
    true
}

fn projected_damage(
    before: &[damage::Item],
    after: &[damage::Item],
    previous: usize,
    current: usize,
    aperture: damage::Pixels,
) -> Vec<damage::Pixels> {
    let incoming = damage::between(&before[..previous], &after[..current], true);
    let overlay = damage::between(&before[previous..], &after[current..], true);
    let visible: Vec<_> = incoming.areas.into_iter()
        .map(|area| damage::overlap(area, aperture))
        .chain(overlay.areas)
        .filter(|area| !damage::is_empty(*area))
        .map(|area| damage::Item::One(damage::Part { key: 0, area }))
        .collect();
    damage::between(&[], &visible, false).areas
}

pub(crate) fn curtain_queries() -> Option<wgpu::QuerySet> {
    let queries = CURTAIN_QUERIES.with_borrow(Clone::clone)?;
    CURTAIN_BAKED.set(true);
    Some(queries)
}

pub(crate) fn curtain_stats() -> Option<wgpu::QuerySet> {
    CURTAIN_STATS.with_borrow(Clone::clone)
}

pub(crate) fn retain_curtain_mesh() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("HEXU_UI_BENCH_CURTAIN_MESH").is_some())
}

pub(crate) fn record_retained_curtain() {
    CURTAIN_RETAINED.set(true);
}

pub(crate) fn bypass_curtain() -> bool {
    BYPASS_CURTAIN.get()
}

pub(crate) fn record_curtain_reveal() {
    CURTAIN_REVEAL.set(true);
}

pub(crate) fn record_curtain_request() {
    CURTAIN_REQUESTED.set(true);
}

pub(super) fn scene(name: &str) -> App {
    if matches!(name, "GroupedTabs" | "OpenTabs") {
        let mut app = App::with_tabs(if name == "GroupedTabs" { 2_000 } else { 500 });
        if name == "OpenTabs" {
            app.state.tab_groups.groups.clear();
        }
        app.state.config.show_cpu_use = false;
        app.state.config.show_fps_hud = false;
        return app;
    }
    let mut app = App::new();
    if matches!(
        name,
        "GraphOrbit" | "GraphNear" | "GraphGuild" | "GraphPlatinum" | "GraphSortie" | "GraphSpydr"
    ) {
        use crate::config::GraphMode;
        app.add_workspaces(320);
        super::populate_graph(&mut app.state, 320);
        app.state.config.agent_graph_mode = match name {
            "GraphGuild" => GraphMode::Guild,
            "GraphPlatinum" => GraphMode::Platinum,
            "GraphSortie" => GraphMode::Sortie,
            "GraphSpydr" => GraphMode::Spydr,
            _ => GraphMode::Classic,
        };
        app.state.config.show_cpu_use = false;
        app.state.config.show_fps_hud = false;
        return app;
    }
    app.add_workspaces(if name == "LargeBoard" { 10_000 } else { 40 });
    let state = &mut app.state;
    state.config.show_cpu_use = false;
    state.config.show_fps_hud = false;
    state.show_left_sidebar = true;
    state.show_right_explorer = false;
    if matches!(name, "Home" | "Sidebar") {
        return app;
    }
    state.select_agent("ag-0".into());
    state.timelines.insert("ag-0".into(), history(203));
    match name {
        "Conversation" | "ThemeChange" => {}
        "LongChat" | "LongFind" => {
            state.timelines.insert("ag-0".into(), history(10_000));
            if name == "LongFind" {
                state.find.open();
                state.find.query = "turn".into();
            }
        }
        "StreamTable" => {
            let mut timeline = history(1);
            let text = format!("| a | b | c |\n|---|---|---|\n{}", super::TABLE.repeat(200));
            timeline.push_item(super::item(json!({
                "type": "assistant_message", "messageId": "live", "text": text,
            })), super::STAMP, Some(1));
            state.timelines.insert("ag-0".into(), timeline);
        }
        "LargeBoard" => state.open_view(ActiveView::Tasks),
        "ToolOutput" => {
            state.timelines.insert("ag-0".into(), super::tool_history(4 << 20));
            state.find.open();
        }
        "DenseFind" => {
            let mut timeline = history(1);
            let reply = super::item(json!({
                "type": "assistant_message", "text": "test ".repeat(2_000),
            }));
            timeline.push_item(reply, super::STAMP, Some(1));
            state.timelines.insert("ag-0".into(), timeline);
            state.find.open();
            state.find.query = "t".into();
        }
        "ZenFlight" => {
            state.config.animate_interface = true;
            state.show_right_explorer = true;
            state.explorer.active_tab = ExplorerTab::Files;
            state.explorer.files = (0..200).map(|i| file(&format!("file{i}.rs"))).collect();
        }
        "Platinum" | "PlatinumSettings" | "PlatinumBoard" => {
            state.theme = crate::theme::ThemeKind::MacOs9;
            state.config.theme = state.theme;
            state.config.titlebar_style = crate::config::TitlebarStyle::Custom;
            state.sync_theme(&app.ctx);
            match name {
                "PlatinumSettings" => state.open_view(ActiveView::Settings),
                "PlatinumBoard" => {
                    state.show_right_explorer = true;
                    state.explorer.active_tab = ExplorerTab::Board;
                }
                _ => {
                    state.show_right_explorer = true;
                    state.explorer.active_tab = ExplorerTab::Files;
                    state.explorer.files = (0..200).map(|i| file(&format!("file{i}.rs"))).collect();
                }
            }
        }
        "GlassSortie" | "GlassBoard" | "GlassSpydr" | "AeroSortie" | "AeroBoard" | "AeroSpydr" => {
            let theme = if name.starts_with("Glass") {
                crate::theme::ThemeKind::LiquidGlass
            } else {
                crate::theme::ThemeKind::VistaAero
            };
            state.theme = theme;
            state.config.theme = theme;
            state.config.titlebar_style = crate::config::TitlebarStyle::Custom;
            state.sync_theme(&app.ctx);
            if name.ends_with("Sortie") {
                state.show_right_explorer = true;
                state.explorer.active_tab = ExplorerTab::Sortie;
            } else if name.ends_with("Board") {
                state.show_right_explorer = true;
                state.explorer.active_tab = ExplorerTab::Board;
            } else {
                state.open_view(ActiveView::Spydr);
            }
        }
        "VistaAero" | "LiquidGlass" => {
            state.theme = crate::theme::ThemeKind::from_name(name).unwrap();
            state.config.theme = state.theme;
            state.sync_theme(&app.ctx);
        }
        "Split" => {
            state.timelines.insert("ag-1".into(), history(203));
            state.split_active(crate::tabs_layout::SplitAxis::Horizontal, Some("ag-1".into()));
        }
        "Spydr.Loaded" | "Spydr.Busy" => {
            state.open_view(ActiveView::Spydr);
            assert_eq!(state.active_view, ActiveView::Spydr);
            state.spydr.populate_bench(&state.daemon_url);
            if name == "Spydr.Busy" {
                state.spydr.staff_bench(32);
            }
            state.graph.view.prepare_bench_texture(&app.ctx);
        }
        "Vibe" => state.vibe.active = true,
        "Diff" => {
            state.show_right_explorer = true;
            state.explorer.active_tab = ExplorerTab::Changes;
            state.explorer.diff_loaded = true;
            let lines: Vec<_> = (0..200)
                .map(|i| {
                    json!({
                        "type": "add", "content": format!("let value = {i};")
                    })
                })
                .collect();
            state.explorer.diff_files = vec![
                serde_json::from_value(json!({
                    "path": "src/alpha.rs", "additions": lines.len(), "deletions": 0,
                    "hunks": [{"oldStart": 1, "newStart": 1, "header": "@@ -1,0 +1,200 @@", "lines": lines}]
                }))
                .unwrap(),
            ];
            state.explorer.diff_version = 1;
            crate::diff_cache::with_explorer_state(crate::ui::explorer::view_id(), |view| {
                view.selected_diff_file = Some("src/alpha.rs".into());
            });
        }
        _ => {
            if let Some(tab) = name.strip_prefix("Explorer.") {
                state.show_right_explorer = true;
                state.explorer.active_tab = serde_json::from_value(json!(tab)).unwrap();
                state.explorer.files = (0..200).map(|i| file(&format!("file{i}.rs"))).collect();
            } else {
                let view: ActiveView = serde_json::from_value(json!(name)).unwrap();
                state.open_view(view);
                assert_eq!(state.active_view, view, "disabled view");
            }
        }
    }
    app
}

pub fn run() {
    let frames = std::env::var("HEXU_UI_FRAMES").map_or(120, |n| n.parse::<usize>().expect("frame count"));
    assert!(frames > 0);
    let only = std::env::var("HEXU_UI_SCENES").unwrap_or_default();
    let scenes = [
        "Home",
        "Sidebar",
        "Conversation",
        "ThemeChange",
        "LongChat",
        "LongFind",
        "GroupedTabs",
        "OpenTabs",
        "StreamTable",
        "ToolOutput",
        "DenseFind",
        "LargeBoard",
        "Split",
        "Explorer.Files",
        "Explorer.Changes",
        "Explorer.Board",
        "Explorer.Tasks",
        "Explorer.Subagents",
        "Explorer.Processes",
        "Explorer.Memory",
        "Explorer.Disk",
        "Explorer.Cua",
        "Explorer.Sortie",
        "Diff",
        "Terminal",
        "Browser",
        "Settings",
        "Processes",
        "Statistics",
        "AgentGraph",
        "GraphOrbit",
        "GraphNear",
        "GraphGuild",
        "GraphPlatinum",
        "GraphSortie",
        "GraphSpydr",
        "ZenFlight",
        "Platinum",
        "PlatinumSettings",
        "PlatinumBoard",
        "GlassSortie",
        "GlassBoard",
        "GlassSpydr",
        "AeroSortie",
        "AeroBoard",
        "AeroSpydr",
        "Arena",
        "Hive",
        "Spydr.Loaded",
        "Spydr.Busy",
        "Schedules",
        "Vibe",
        "Tasks",
        "NewWorkspace",
        "Skills",
        "VistaAero",
        "LiquidGlass",
        "Map",
        "Sweep",
        "ImportSessions",
        "BugReports",
        "Aliases",
        "Subscriptions",
        "Yolo",
    ];
    super::load_grammar();
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::PRIMARY;
    let instance = wgpu::Instance::new(descriptor);
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let adapter = runtime
        .block_on(instance.request_adapter(&Default::default()))
        .expect("adapter");
    let info = adapter.get_info();
    eprintln!("{} {:?} {}", info.name, info.device_type, info.driver_info);
    let count_shaders = std::env::var_os("HEXU_UI_BENCH_SHADER_STATS").is_some();
    let mut required_features = wgpu::Features::TIMESTAMP_QUERY;
    if count_shaders {
        required_features |= wgpu::Features::PIPELINE_STATISTICS_QUERY;
    }
    let descriptor = wgpu::DeviceDescriptor {
        required_features,
        ..Default::default()
    };
    let (device, queue) = runtime
        .block_on(adapter.request_device(&descriptor))
        .expect("timestamp queries");
    let target_format = wgpu::TextureFormat::Rgba8Unorm;
    let shots = std::env::var_os("HEXU_UI_BENCH_THEME_SHOTS").map(std::path::PathBuf::from);
    let verify_damage = std::env::var_os("HEXU_UI_BENCH_VERIFY_DAMAGE").is_some();
    let track_damage = std::env::var_os("HEXU_UI_BENCH_DAMAGE").is_some();
    let damage_limit = std::env::var("HEXU_UI_BENCH_DAMAGE_LIMIT").map_or(30, |limit| limit.parse::<i64>().expect("percent of target"));
    assert!((0..=100).contains(&damage_limit));
    let extent = wgpu::Extent3d { width: SIZE[0], height: SIZE[1], depth_or_array_layers: 1 };
    let new_target = || {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Target { texture, view, shown: None, aperture_prefix: None }
    };
    let row_bytes = (SIZE[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let reference = verify_damage.then(new_target);
    let frame_bytes = u64::from(row_bytes * SIZE[1]);
    let pixels = (shots.is_some() || verify_damage).then(|| device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("theme benchmark frame"),
        size: frame_bytes * if verify_damage { 2 } else { 1 },
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    }));
    let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: 4,
    });
    let statistics = count_shaders.then(|| device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("Theme vertex and fragment invocations"),
        ty: wgpu::QueryType::PipelineStatistics(
            wgpu::PipelineStatisticsTypes::VERTEX_SHADER_INVOCATIONS | wgpu::PipelineStatisticsTypes::FRAGMENT_SHADER_INVOCATIONS,
        ),
        count: 2,
    }));
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: if count_shaders { STAT_RESOLVE_OFFSET + 32 } else { 32 },
            usage,
            mapped_at_creation: false,
        })
    };
    use wgpu::BufferUsages as Usage;
    let resolve = buffer(Usage::QUERY_RESOLVE | Usage::COPY_SRC);
    let read = buffer(Usage::MAP_READ | Usage::COPY_DST);
    let shapes = std::env::var_os("HEXU_UI_BENCH_SHAPES").is_some();
    let mut ran = false;
    for name in scenes {
        if !only.is_empty() && !only.split(',').any(|s| s == name) {
            continue;
        }
        ran = true;
        alone(|| {
            let mut renderer = egui_wgpu::Renderer::new(&device, target_format, Default::default());
            if info.device_type == wgpu::DeviceType::Cpu {
                renderer.set_software_rasterizer(true);
            }
            let render = egui_wgpu::RenderState {
                adapter: adapter.clone(),
                available_adapters: Vec::new(),
                instance: instance.clone(),
                device: device.clone(),
                queue: queue.clone(),
                target_format,
                renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
            };
            if !shapes {
                crate::pane::use_gpu(Some(render.clone()));
            }
            let mut app = scene(name);
            if let Ok(theme) = std::env::var("HEXU_UI_BENCH_THEME") {
                app.state.theme = crate::theme::ThemeKind::from_name(&theme).expect("theme name");
                app.state.config.theme = app.state.theme;
                app.state.sync_theme(&app.ctx);
            }
            let theme_change = name == "ThemeChange";
            let opaque_aperture = theme_change && std::env::var_os("HEXU_UI_BENCH_CURTAIN_OPAQUE_APERTURE").is_some();
            let stable_aperture_damage = opaque_aperture && std::env::var_os("HEXU_UI_BENCH_APERTURE_DAMAGE").is_some();
            let project_aperture_damage = stable_aperture_damage && std::env::var_os("HEXU_UI_BENCH_APERTURE_PROJECT").is_some();
            ASSUME_OPAQUE_CURTAIN.set(opaque_aperture);
            let curtain_bypassed = theme_change && std::env::var_os("HEXU_UI_BENCH_NO_CURTAIN").is_some();
            BYPASS_CURTAIN.set(curtain_bypassed);
            if theme_change {
                app.state.config.animate_interface = true;
                app.state.sync_theme(&app.ctx);
                CURTAIN_QUERIES.set(Some(query_set.clone()));
                CURTAIN_STATS.set(statistics.clone());
            }
            if !shapes {
                crate::ui::vibe::set_target_format(&app.ctx, target_format);
                crate::ui::glass::set_target_format(&app.ctx, target_format);
            }
            let counters = counters::Counters::open();
            let mut samples = Vec::with_capacity(frames);
            let mut targets: Vec<_> = (0..if track_damage { 3 } else { 1 }).map(|_| new_target()).collect();
            let mut partial_frames = 0;
            let mut drawn_pixels = 0;
            let mut full_unknown = 0;
            let mut full_unseeded = 0;
            let mut full_large = 0;
            let mut texture_invalidations = 0;
            let mut vertex_invocations = 0_u64;
            let mut fragment_invocations = 0_u64;
            let mut opaque_aperture_frames = 0;
            let mut retained_frames = 0;
            let mut reveal_frames = 0;
            let mut theme_changes = 0;
            let warm = if matches!(name, "GraphOrbit" | "GraphNear") { 360 } else { 40 };
            let mut loading = matches!(name, "GraphOrbit" | "GraphNear");
            let mut i = 0;
            let began = Instant::now();
            while i < warm + frames {
                let x = if name == "Sidebar" { 120.0 } else { 576.0 };
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(SIZE[0] as f32, SIZE[1] as f32),
                    )),
                    time: Some(1.0 + i as f64 * 0.016),
                    events: if theme_change {
                        (i == 0).then(|| egui::Event::PointerMoved(egui::pos2(576.0, 410.0))).into_iter().collect()
                    } else {
                        vec![egui::Event::PointerMoved(egui::pos2(x, 110.0 + (i % 120) as f32 * 4.0))]
                    },
                    ..Default::default()
                };
                if name == "GraphNear" && i == 240 {
                    input.events = vec![
                        egui::Event::PointerMoved(egui::pos2(700.0, 400.0)),
                        egui::Event::Zoom(1.9),
                    ];
                }
                if i == warm {
                    crate::pane::take_counts();
                    if theme_change && std::env::var_os("HEXU_UI_BENCH_CURTAIN_PROFILE").is_some() {
                        CURTAIN_PROFILE.set(Some([0; 5]));
                    }
                }
                if name == "ZenFlight" && (i == warm || i == warm + 75) {
                    app.state.toggle_zen_mode(&app.ctx);
                }
                let allocs = ALLOCS.load(Relaxed);
                if let Some(c) = &counters {
                    c.start();
                }
                let start = Instant::now();
                if matches!(name, "GroupedTabs" | "OpenTabs") {
                    app.state.changes.pane(crate::pane::Pane::Tabs);
                }
                if name == "StreamTable" {
                    let timeline = app.state().timelines.get_mut("ag-0").unwrap();
                    timeline.push_item(super::item(json!({
                        "type": "assistant_message", "messageId": "live", "text": super::TABLE,
                    })), super::STAMP, None);
                }
                let mut next_theme = (theme_change && i >= warm && (i - warm) % 22 == 0).then(|| {
                    if ((i - warm) / 22) % 2 == 0 {
                        crate::theme::ThemeKind::Midnight
                    } else {
                        crate::theme::ThemeKind::HexuDark
                    }
                });
                let mut out = app.ctx.run_ui(input, |ui| {
                    if let Some(theme) = next_theme.take() {
                        app.state.theme = theme;
                        app.state.config.theme = theme;
                        app.state.sync_theme(ui.ctx());
                    }
                    crate::ui::render_app(ui, &mut app.state);
                });
                let retained = CURTAIN_RETAINED.take();
                let revealed = CURTAIN_REVEAL.take();
                let changed_theme = CURTAIN_REQUESTED.take();
                if opaque_aperture && !stable_aperture_damage && clip_opaque_aperture(&mut out.shapes) && i >= warm {
                    opaque_aperture_frames += 1;
                }
                let layout = start.elapsed();
                let count = out.shapes.len();
                let mut jobs = app.ctx.tessellate(out.shapes, out.pixels_per_point);
                let tessellated = start.elapsed();
                let screen = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: SIZE,
                    pixels_per_point: out.pixels_per_point,
                };
                if track_damage && out.textures_delta.set.iter().any(|(id, deltas)| {
                    *id != egui::TextureId::default() || deltas.iter().any(egui::epaint::ImageDelta::is_whole)
                }) {
                    if i >= warm {
                        texture_invalidations += targets.iter().filter(|target| target.shown.is_some()).count();
                    }
                    for target in &mut targets {
                        target.shown = None;
                    }
                }
                let target_index = i % targets.len();
                let target = &mut targets[target_index];
                let mut renderer = render.renderer.write();
                for (id, deltas) in &out.textures_delta.set {
                    for delta in deltas {
                        renderer.update_texture(&device, &queue, *id, delta);
                    }
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                let extra = (!stable_aperture_damage).then(|| renderer.update_buffers(&device, &queue, &mut encoder, &jobs, &screen));
                let before = target.shown.take();
                let mut notes = damage::Notes { items: Vec::new(), jobs: Vec::new(), before: before.as_deref().unwrap_or_default() };
                let aperture = if stable_aperture_damage {
                    OPAQUE_APERTURE.take().and_then(|(window, marker)| jobs.iter().position(|job| {
                        matches!(&job.primitive, Primitive::Callback(callback) if Arc::ptr_eq(&callback.callback, &marker.callback))
                    }).map(|start| (window, start)))
                } else {
                    None
                };
                let mut incoming_notes = None;
                let noted = track_damage && if let Some((window, start)) = aperture.filter(|_| project_aperture_damage) {
                    egui_wgpu::Renderer::note(&jobs[..start], &screen, &mut notes) && {
                        incoming_notes = Some((notes.items.len(), damage::pixels(window, screen.pixels_per_point)));
                        egui_wgpu::Renderer::note(&jobs[start..], &screen, &mut notes)
                    }
                } else {
                    egui_wgpu::Renderer::note(&jobs, &screen, &mut notes)
                };
                if let Some((window, start)) = aperture {
                    // The outgoing draw reports pixels it exposes. Keep incoming damage notes in
                    // fixed coordinates so moving the clip does not invalidate stationary draws.
                    for job in &mut jobs[..start] {
                        job.clip_rect = job.clip_rect.intersect(window);
                    }
                    opaque_aperture_frames += usize::from(i >= warm);
                }
                let extra = extra.unwrap_or_else(|| renderer.update_buffers(&device, &queue, &mut encoder, &jobs, &screen));
                let damage::Notes { items, jobs: job_bounds, .. } = notes;
                let candidate = before.filter(|_| noted).map(|before| {
                    if let (Some(previous), Some((current, aperture))) = (target.aperture_prefix, incoming_notes) {
                        projected_damage(&before, &items, previous, current, aperture)
                    } else {
                        damage::between(&before, &items, true).areas
                    }
                });
                let redraw = candidate.as_ref().filter(|areas| damage::covered(areas) <= FULL_PIXELS * damage_limit / 100);
                target.shown = noted.then_some(items);
                target.aperture_prefix = incoming_notes.map(|(prefix, _)| prefix);
                if i >= warm && track_damage {
                    partial_frames += usize::from(redraw.is_some());
                    drawn_pixels += redraw.as_ref().map_or(FULL_PIXELS, |areas| damage::covered(areas));
                    match (noted, candidate.is_some(), redraw.is_some()) {
                        (false, _, _) => full_unknown += 1,
                        (true, false, _) => full_unseeded += 1,
                        (true, true, false) => full_large += 1,
                        _ => {}
                    }
                }
                if redraw.is_some() {
                    renderer.prepare_fill(&device, &queue, target_format, [0.0, 0.0, 0.0, 1.0]);
                }
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: if redraw.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) },
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                            query_set: &query_set,
                            beginning_of_pass_write_index: Some(0),
                            end_of_pass_write_index: Some(1),
                        }),
                        ..Default::default()
                    })
                    .forget_lifetime();
                if let Some(queries) = &statistics {
                    pass.begin_pipeline_statistics_query(queries, 0);
                }
                if let Some(areas) = redraw {
                    renderer.render_again(&mut pass, &jobs, &screen, &job_bounds, areas);
                } else {
                    renderer.render(&mut pass, &jobs, &screen);
                }
                if count_shaders {
                    pass.end_pipeline_statistics_query();
                }
                drop(pass);
                if let (Some(reference), Some(pixels)) = (&reference, &pixels) {
                    let mut full = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &reference.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                        })],
                        ..Default::default()
                    }).forget_lifetime();
                    renderer.render(&mut full, &jobs, &screen);
                    drop(full);
                    for (tex, offset) in [(&target.texture, 0), (&reference.texture, frame_bytes)] {
                        encoder.copy_texture_to_buffer(tex.as_image_copy(), wgpu::TexelCopyBufferInfo {
                            buffer: pixels,
                            layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(row_bytes), rows_per_image: None },
                        }, extent);
                    }
                }
                let baked = CURTAIN_BAKED.take();
                let query_count = if baked { 4 } else { 2 };
                encoder.resolve_query_set(&query_set, 0..query_count, &resolve, 0);
                encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, u64::from(query_count) * 8);
                if let Some(queries) = &statistics {
                    let count = if baked { 2 } else { 1 };
                    encoder.resolve_query_set(queries, 0..count, &resolve, STAT_RESOLVE_OFFSET);
                    encoder.copy_buffer_to_buffer(&resolve, STAT_RESOLVE_OFFSET, &read, 32, u64::from(count) * 16);
                }
                queue.submit(extra.into_iter().chain([encoder.finish()]));
                let cpu = start.elapsed();
                let events = counters.as_ref().map(counters::Counters::stop);
                let allocations = ALLOCS.load(Relaxed) - allocs;
                for id in &out.textures_delta.free {
                    renderer.free_texture(id);
                }
                out.textures_delta.clear();
                drop(renderer);
                read.slice(..)
                    .map_async(wgpu::MapMode::Read, |done| done.expect("timestamps"));
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let bytes = read.slice(..).get_mapped_range().unwrap();
                let ticks: &[u64] = bytemuck::cast_slice(&bytes);
                let pass_us = (ticks[1] - ticks[0]) as f32 * queue.get_timestamp_period() / 1000.0;
                let bake_us = if baked { (ticks[3] - ticks[2]) as f32 * queue.get_timestamp_period() / 1000.0 } else { 0.0 };
                if i >= warm && count_shaders {
                    vertex_invocations += ticks[4] + if baked { ticks[6] } else { 0 };
                    fragment_invocations += ticks[5] + if baked { ticks[7] } else { 0 };
                }
                drop(bytes);
                read.unmap();
                if verify_damage && let Some(pixels) = &pixels {
                    pixels.slice(..).map_async(wgpu::MapMode::Read, |done| done.expect("comparison pixels"));
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    let mapped = pixels.slice(..).get_mapped_range().unwrap();
                    let (partial, full) = mapped.split_at(frame_bytes as usize);
                    let mismatches = partial.chunks_exact(row_bytes as usize).zip(full.chunks_exact(row_bytes as usize))
                        .map(|(a, b)| a[..SIZE[0] as usize * 4].iter().zip(&b[..SIZE[0] as usize * 4])
                            .filter(|(a, b)| a != b).count()).sum::<usize>();
                    assert_eq!(mismatches, 0, "{name} frame {i} differs from a full redraw");
                    drop(mapped);
                    pixels.unmap();
                }
                if theme_change && i >= warm && let (Some(folder), Some(pixels)) = (&shots, &pixels) {
                    let mut copy = device.create_command_encoder(&Default::default());
                    copy.copy_texture_to_buffer(
                        target.texture.as_image_copy(),
                        wgpu::TexelCopyBufferInfo {
                            buffer: pixels,
                            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: None },
                        },
                        extent,
                    );
                    queue.submit([copy.finish()]);
                    pixels.slice(..).map_async(wgpu::MapMode::Read, |done| done.expect("frame pixels"));
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    let mapped = pixels.slice(..).get_mapped_range().unwrap();
                    let rgba: Vec<u8> = mapped[..frame_bytes as usize].chunks_exact(row_bytes as usize)
                        .flat_map(|row| row[..(SIZE[0] * 4) as usize].iter().copied()).collect();
                    drop(mapped);
                    pixels.unmap();
                    let path = folder.join(format!("{:03}.png", i - warm));
                    image::save_buffer(path, &rgba, SIZE[0], SIZE[1], image::ColorType::Rgba8).expect("theme benchmark frame");
                }
                if loading {
                    if !app.state.graph.view.is_ready() {
                        assert!(began.elapsed().as_secs() < 60, "graph textures failed to load");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                    app.state.graph.galaxy.measure_activity(1_796_200_000);
                    loading = false;
                }
                if i >= warm {
                    retained_frames += usize::from(retained);
                    reveal_frames += usize::from(revealed);
                    theme_changes += usize::from(changed_theme);
                    let upload: usize = jobs
                        .iter()
                        .map(|job| match &job.primitive {
                            Primitive::Mesh(m) => {
                                std::mem::size_of_val(&m.vertices[..]) + std::mem::size_of_val(&m.indices[..])
                            }
                            _ => 0,
                        })
                        .sum();
                    samples.push([
                        cpu.as_secs_f32() * 1e6,
                        layout.as_secs_f32() * 1e6,
                        (tessellated - layout).as_secs_f32() * 1e6,
                        pass_us,
                        count as f32,
                        jobs.len() as f32,
                        upload as f32,
                        allocations as f32,
                        events.map_or(0, |e| e[0]) as f32,
                        events.map_or(0, |e| e[1]) as f32,
                        bake_us,
                    ]);
                }
                i += 1;
            }
            if name == "Spydr.Loaded" {
                assert_eq!((app.state.spydr.tasks().len(), app.state.spydr.all_calls().len()), (341, 256));
            }
            let of = |i: usize| percentiles(samples.iter().map(|s| s[i]));
            let snapshots = samples.iter().filter(|s| s[10] > 0.0).count();
            let curtain_phases = CURTAIN_PROFILE.take().map(|[atlas, capture, batch, upload, draw]| json!({
                "atlas_ns": atlas, "capture_ns": capture, "batch_ns": batch, "upload_ns": upload, "draw_ns": draw,
            }));
            if theme_change && frames.is_multiple_of(22) {
                assert_eq!(theme_changes, frames / 22, "the theme fixture must apply every scheduled switch");
            }
            if theme_change && !curtain_bypassed && frames >= 22 && std::env::var_os("HEXU_UI_BENCH_CURTAIN_SNAPSHOT").is_some() {
                assert!(snapshots > 0, "the snapshot experiment did not capture any measured frames");
            }
            if theme_change && !curtain_bypassed && frames >= 22 && retain_curtain_mesh() {
                assert!(retained_frames > 0, "the retained-mesh experiment did not render any measured frames");
            }
            if opaque_aperture && frames >= 22 {
                assert!(opaque_aperture_frames > 0, "opaque aperture needs an accelerated curtain callback");
            }
            println!(
                "{}",
                json!({
                    "scene": name, "theme": format!("{:?}", app.state.theme), "view": format!("{:?}", app.state.active_view), "frames": frames,
                    "cpu_us": of(0), "layout_us": of(1), "tess_us": of(2), "pass_us": of(3),
                    "snapshot_pass_us": theme_change.then(|| of(10)),
                    "snapshot_frames": theme_change.then_some(snapshots),
                    "retained_mesh_frames": theme_change.then_some(retained_frames),
                    "reveal_frames": theme_change.then_some(reveal_frames),
                    "theme_changes": theme_change.then_some(theme_changes),
                    "partial_frames": track_damage.then_some(partial_frames),
                    "damage_limit_percent": track_damage.then_some(damage_limit),
                    "drawn_pixels": track_damage.then_some(drawn_pixels),
                    "full_unknown": track_damage.then_some(full_unknown),
                    "full_unseeded": track_damage.then_some(full_unseeded),
                    "full_large": track_damage.then_some(full_large),
                    "texture_invalidations": track_damage.then_some(texture_invalidations),
                    "vertex_invocations": count_shaders.then_some(vertex_invocations),
                    "fragment_invocations": count_shaders.then_some(fragment_invocations),
                    "opaque_aperture_frames": opaque_aperture_frames,
                    "curtain_phases": curtain_phases,
                    "total_pass_us": theme_change.then(|| percentiles(samples.iter().map(|s| s[3] + s[10]))),
                    "cpu_sum_us": theme_change.then(|| samples.iter().map(|s| f64::from(s[0])).sum::<f64>()),
                    "pass_sum_us": theme_change.then(|| samples.iter().map(|s| f64::from(s[3]) + f64::from(s[10])).sum::<f64>()),
                    "shapes": of(4), "jobs": of(5), "mesh_bytes": of(6), "allocs": of(7),
                    "instructions": counters.as_ref().map(|_| of(8)), "cycles": counters.as_ref().map(|_| of(9)),
                    "why": crate::pane::take_counts(),
                })
            );
        });
    }
    assert!(ran, "no matching HEXU_UI_SCENES");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::benchmark_offscreen as offscreen;
    use egui::epaint::ClippedShape;

    #[test]
    fn projected_damage_excludes_hidden_incoming_draws_and_keeps_overlays() {
        let aperture = [200, 200, 600, 600];
        let hidden = [30, 30, 180, 180];
        let overlay = [900, 100, 1100, 300];
        let part = |key, area| damage::Item::One(damage::Part { key, area });
        let before = [part(1, hidden), part(2, overlay)];
        let after = [part(3, hidden), part(4, overlay)];
        assert_eq!(projected_damage(&before, &after, 1, 1, aperture), [overlay]);

        let incoming = [150, 250, 400, 450];
        let before = [part(1, incoming), part(2, overlay)];
        let after = [part(3, incoming), part(4, overlay)];
        let actual = projected_damage(&before, &after, 1, 1, aperture);
        assert_eq!(actual.len(), 2);
        assert!(actual.contains(&[200, 250, 400, 450]));
        assert!(actual.contains(&overlay));
    }

    #[test]
    fn retained_curtain_matches_mesh_replay_over_the_same_live_conversation() {
        alone(|| {
            let Some(render) = offscreen::render_state() else { return };
            crate::pane::use_gpu(Some(render.clone()));
            crate::pane::keep(false);
            let mut app = scene("ThemeChange");
            app.state.config.animate_interface = true;
            let size = egui::vec2(SIZE[0] as f32, SIZE[1] as f32);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let input = |time| egui::RawInput { time: Some(time), screen_rect: Some(screen), ..Default::default() };
            let mut picture = Vec::new();
            let mut unbatched = Vec::new();
            let mut atlas = None;
            let old = app.ctx.run_ui(input(1.0), |ui| {
                crate::ui::render_app(ui, &mut app.state);
                let ctx = ui.ctx();
                picture = crate::render_cache::picture(ctx, screen);
                let image = ctx.fonts(|fonts| fonts.image());
                let copy = ctx.load_texture("paired curtain atlas", image, egui::TextureOptions::LINEAR);
                unbatched = crate::render_cache::mesh_shapes(crate::render_cache::picture_primitives(ctx)).collect();
                for shape in picture.iter_mut().map(|(_, shape)| shape)
                    .chain(unbatched.iter_mut().map(|entry| &mut entry.shape))
                {
                    if let egui::Shape::Mesh(mesh) = shape && mesh.texture_id == egui::TextureId::default() {
                        Arc::make_mut(mesh).texture_id = copy.id();
                    }
                }
                atlas = Some(copy);
            });
            let displayed = offscreen::pixels(&app.ctx, &render, old, size, wgpu::Color::BLACK);
            let _atlas = atlas.expect("preserve the outgoing glyph atlas");
            let outgoing = egui::FullOutput {
                shapes: picture.iter().map(|(clip, shape)| ClippedShape::new(*clip, shape.clone())).collect(),
                pixels_per_point: 1.0,
                ..Default::default()
            };
            let black = offscreen::pixels(&app.ctx, &render, outgoing.clone(), size, wgpu::Color::BLACK);
            let white = offscreen::pixels(&app.ctx, &render, outgoing, size, wgpu::Color::WHITE);
            let raw = offscreen::pixels(&app.ctx, &render, egui::FullOutput {
                shapes: unbatched,
                pixels_per_point: 1.0,
                ..Default::default()
            }, size, wgpu::Color::BLACK);
            let width = SIZE[0] as usize;
            let height = SIZE[1] as usize;
            assert_eq!(black.len(), width * height * 4);
            assert_eq!(white.len(), black.len());
            let masks: Vec<bool> = black.chunks_exact(4).zip(white.chunks_exact(4))
                .map(|(black, white)| black == white).collect();
            let invariant = masks.iter().filter(|&&same| same).count();
            let displayed_mismatch = displayed.chunks_exact(4).zip(black.chunks_exact(4))
                .filter(|(displayed, captured)| displayed != captured).count();
            let mut tiled = 0;
            for y in (0..height).step_by(16) {
                for x in (0..width).step_by(16) {
                    let right = (x + 16).min(width);
                    let bottom = (y + 16).min(height);
                    if (y..bottom).all(|row| masks[row * width + x..row * width + right].iter().all(|&same| same)) {
                        tiled += (right - x) * (bottom - y);
                    }
                }
            }
            eprintln!(
                "Outgoing curtain backdrop invariance: {invariant} pixels, {tiled} in whole tiles, {} total.",
                width * height,
            );
            eprintln!("Display and capture differ at {displayed_mismatch} pixels.");
            let raw_mismatch = raw.chunks_exact(4).zip(black.chunks_exact(4))
                .filter(|(unbatched, captured)| unbatched != captured).count();
            eprintln!("Batched and unbatched capture differ at {raw_mismatch} pixels.");
            let retained = crate::pane::RetainedPicture::upload(&app.ctx, &picture, screen).expect("kept conversation meshes");
            app.state.preview_theme(&app.ctx, crate::theme::ThemeKind::Light);
            app.state.apply_next_look(&app.ctx);
            let mut incoming = app.ctx.run_ui(input(1.016), |ui| crate::ui::render_app(ui, &mut app.state));
            let free = std::mem::take(&mut incoming.textures_delta.free);
            let (window, strips) = crate::ui::curtain::aperture_strips(screen, egui::pos2(576.0, 410.0), 0.41);
            let mut direct = incoming.clone();
            for (clip, shape) in picture {
                for strip in strips {
                    let clip = clip.intersect(strip);
                    if clip.is_positive() {
                        direct.shapes.push(ClippedShape::new(clip, shape.clone()));
                    }
                }
            }
            let mut occlusion = direct.clone();
            for shape in &mut occlusion.shapes[..incoming.shapes.len()] {
                shape.clip_rect = shape.clip_rect.intersect(window);
            }
            let original = offscreen::pixels(&app.ctx, &render, direct, size, wgpu::Color::BLACK);
            if invariant == width * height {
                occlusion.textures_delta.clear();
                let cropped = offscreen::pixels(&app.ctx, &render, occlusion, size, wgpu::Color::BLACK);
                assert!(cropped == original, "clipping incoming draws to the opaque curtain's aperture changed pixels");
            }
            incoming.textures_delta.clear();
            let shape = retained.clipped(&app.ctx, strips).expect("same scale and source textures");
            incoming.shapes.push(ClippedShape::new(screen, shape));
            incoming.textures_delta.free = free;
            let replayed = offscreen::pixels(&app.ctx, &render, incoming, size, wgpu::Color::BLACK);
            let changed = original.iter().zip(replayed).filter(|(a, b)| **a != *b).count();
            drop(retained);
            crate::pane::use_gpu(None);
            assert_eq!(changed, 0, "retained conversation curtain changed color channels");
        });
    }
}
