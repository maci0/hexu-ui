//! Build with `--features bench`. Run `--bench-scale` at powers of ten. Each sample counts hardware events
//! and allocations on its fresh thread alone. Counts are more repeatable than timings on a busy host.
//! Compare paint across builds with per-frame hashes from `--bench-digest` for selected scenes.

pub mod render;
pub mod interactions;
mod upstream_interop;
pub mod voice;

use crate::client::{DaemonClientHandle, Replay};
use crate::config::AppConfig;
use crate::icons::{FileIcon, Icon};
use crate::mono_font;
use crate::protocol::{AgentSnapshot, FileEntry, ProviderSnapshotEntry, TimelineItem, WorkspaceDescriptor};
use crate::state::{ActiveView, AgentEntry, AgentTimeline, AppState, CommandScope, ConnectionState};
use crate::theme::{self, ThemeKind};
use crate::ui;
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A step that would take longer than this, going by the steps before it, is left out.
const STEP_LIMIT_SECS: f64 = 8.0;
const MIN_SAMPLES: usize = 3;
/// Live heap that ends a sweep.
const HEAP_LIMIT: u64 = 3 << 30;
const STAMP: &str = "2026-12-27T02:50:00Z";
/// Keeps agents idle so running spinners don't break determinism.
static NONE_RUNS: AtomicBool = AtomicBool::new(false);

/// Counts what the system allocator hands out.
struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

fn grew(size: usize) {
    ALLOCS.fetch_add(1, Relaxed);
    BYTES.fetch_add(size as u64, Relaxed);
    PEAK.fetch_max(LIVE.fetch_add(size as u64, Relaxed) + size as u64, Relaxed);
}

// SAFETY: every call goes to `System` unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        LIVE.fetch_sub(layout.size() as u64, Relaxed);
        grew(size);
        unsafe { System.realloc(at, layout, size) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as u64, Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// User-space events of the calling thread, read together.
#[cfg(target_os = "linux")]
mod counters {
    pub const NAMES: [&str; 4] = ["instructions", "cycles", "cache_misses", "branch_misses"];
    /// `PERF_COUNT_HW_*` of [`NAMES`].
    const EVENTS: [u64; 4] = [1, 0, 3, 5];

    #[repr(C)]
    #[derive(Default)]
    struct Attr {
        kind: u32,
        size: u32,
        config: u64,
        period: u64,
        sample_type: u64,
        read_format: u64,
        flags: u64,
        rest: [u64; 10],
    }

    pub struct Counters(Vec<i32>);

    impl Drop for Counters {
        fn drop(&mut self) {
            for fd in &self.0 {
                // SAFETY: the descriptor is this value's own.
                unsafe { libc::close(*fd) };
            }
        }
    }

    impl Counters {
        /// `None` where the kernel or its settings do not allow it.
        pub fn open() -> Option<Self> {
            const GROUP: u64 = 1 << 3;
            const DISABLED: u64 = 1;
            const NO_KERNEL: u64 = 1 << 5 | 1 << 6;
            let mut open = Self(Vec::new());
            for event in EVENTS {
                let leader = open.0.first().copied().unwrap_or(-1);
                let attr = Attr {
                    size: size_of::<Attr>() as u32,
                    config: event,
                    read_format: GROUP,
                    flags: NO_KERNEL | if leader < 0 { DISABLED } else { 0 },
                    ..Default::default()
                };
                // SAFETY: `attr` has the size it states, and the call only reads it.
                let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, &raw const attr, 0, -1, leader, 0) };
                if fd < 0 {
                    return None;
                }
                open.0.push(fd as i32);
            }
            Some(open)
        }

        fn control(&self, request: libc::c_ulong) {
            const WHOLE_GROUP: libc::c_int = 1;
            // SAFETY: the descriptor is an open perf event.
            unsafe { libc::ioctl(self.0[0], request, WHOLE_GROUP) };
        }

        pub fn start(&self) {
            self.control(0x2403);
            self.control(0x2400);
        }

        pub fn stop(&self) -> [u64; 4] {
            self.control(0x2401);
            let mut read = [0u64; 5];
            // SAFETY: the group has 4 events, so the kernel writes 5 numbers.
            unsafe { libc::read(self.0[0], read.as_mut_ptr().cast(), size_of_val(&read)) };
            [read[1], read[2], read[3], read[4]]
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod counters {
    pub const NAMES: [&str; 4] = ["instructions", "cycles", "cache_misses", "branch_misses"];
    pub struct Counters;
    impl Counters {
        pub fn open() -> Option<Self> {
            None
        }
        pub fn start(&self) {}
        pub fn stop(&self) -> [u64; 4] {
            [0; 4]
        }
    }
}

fn thread_cpu_us() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the call fills `time`.
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
        time.tv_sec as f64 * 1e6 + time.tv_nsec as f64 * 1e-3
    }
    #[cfg(not(target_os = "linux"))]
    {
        static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        START.elapsed().as_secs_f64() * 1e6
    }
}

fn monotonic_ns() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the call fills `time`.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut time) };
        time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
    }
    #[cfg(not(target_os = "linux"))]
    0
}

/// Lets `perf record --delay=-1 --control=fifo:$HEXU_UI_PERF_CTL,$HEXU_UI_PERF_ACK` see only what is
/// measured.
struct Profiler {
    control: std::fs::File,
    ack: std::fs::File,
}

impl Profiler {
    fn open() -> Option<Self> {
        let control = std::fs::OpenOptions::new().write(true).open(std::env::var_os("HEXU_UI_PERF_CTL")?).ok()?;
        let ack = std::fs::File::open(std::env::var_os("HEXU_UI_PERF_ACK")?).ok()?;
        Some(Self { control, ack })
    }

    fn send(&mut self, command: &str) {
        let sent = self.control.write_all(command.as_bytes());
        let answered = sent.and_then(|()| self.ack.read_exact(&mut [0; 5]));
        answered.expect("perf takes commands");
    }
}

struct Bench {
    /// Starts of case names, each with the only size to run if it has one.
    only: Vec<(String, Option<usize>)>,
    profiler: Option<Profiler>,
    steps: Vec<serde_json::Value>,
}

impl Bench {
    fn runs(&self, case: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|(only, _)| case.starts_with(only.as_str()))
    }

    /// At each size, prepare fresh input with unmeasured `setup`, measure `run` over `ops` repetitions and
    /// report per operation.
    fn sweep<S>(
        &mut self,
        case: &str,
        unit: &str,
        sizes: &[usize],
        ops: impl Fn(usize) -> usize,
        mut setup: impl FnMut(usize) -> S + Send,
        mut run: impl FnMut(&mut S, usize) + Send,
    ) {
        let only = self.only.iter().find(|(only, _)| case.starts_with(only.as_str()));
        if only.is_none() && !self.only.is_empty() {
            return;
        }
        let only_size = only.and_then(|(_, size)| *size);
        let sizes = only_size.as_ref().map_or(sizes, std::slice::from_ref);
        // Seconds per sample of the steps so far: with setup, and the measured part alone.
        let mut spent: Vec<[f64; 2]> = Vec::new();
        for &n in sizes {
            // Leave extra headroom when the measured work grew faster than the input.
            let growth = match spent[..] {
                [.., [_, a], [_, b]] if a > 1e-3 => (b / a).max(10.0).powi(2) / 10.0,
                _ => 10.0,
            };
            let forecast = spent.last().map_or(0.0, |[all, run]| (all - run) * 10.0 + run * growth);
            if MIN_SAMPLES as f64 * forecast > STEP_LIMIT_SECS {
                let reason = format!("would exceed {STEP_LIMIT_SECS} s");
                self.steps.push(json!({ "case": case, "unit": unit, "n": n, "skipped": reason }));
                break;
            }
            let began = Instant::now();
            let ops = ops(n);
            let (mut cpu, mut wall, mut events, mut heap) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            while cpu.len() < MIN_SAMPLES || (cpu.len() < 9 && began.elapsed().as_secs_f64() < 0.4) {
                // On a thread of its own, or it would find the last sample's work in the caches of
                // the thread.
                let sample = || {
                    let counters = counters::Counters::open();
                    let mut input = setup(n);
                    let before = (ALLOCS.load(Relaxed), BYTES.load(Relaxed), LIVE.load(Relaxed));
                    PEAK.store(before.2, Relaxed);
                    if let Some(profiler) = &mut self.profiler {
                        profiler.send("enable\n");
                    }
                    let (t0, c0) = (Instant::now(), thread_cpu_us());
                    if let Some(counters) = &counters {
                        counters.start();
                    }
                    run(&mut input, n);
                    if let Some(counters) = &counters {
                        events.push(counters.stop());
                    }
                    cpu.push(thread_cpu_us() - c0);
                    wall.push(t0.elapsed().as_secs_f64() * 1e6);
                    if let Some(profiler) = &mut self.profiler {
                        profiler.send("disable\n");
                    }
                    heap.push([
                        ALLOCS.load(Relaxed) - before.0,
                        BYTES.load(Relaxed) - before.1,
                        PEAK.load(Relaxed).saturating_sub(before.2),
                        before.2,
                    ]);
                };
                std::thread::scope(|scope| {
                    let thread = std::thread::Builder::new().stack_size(16 << 20).spawn_scoped(scope, sample);
                    thread.expect("a thread").join().expect("the sample runs");
                });
            }
            let median = |mut v: Vec<f64>| {
                v.sort_by(f64::total_cmp);
                v[v.len() / 2]
            };
            let spread = |v: &[f64]| {
                let (low, high) = v.iter().fold((f64::MAX, 0.0f64), |(l, h), x| (l.min(*x), h.max(*x)));
                [low, high]
            };
            let per_op = |x: f64| x / ops as f64;
            let step_samples = cpu.len();
            let mut step = json!({
                "case": case, "unit": unit, "n": n, "ops": ops, "samples": cpu.len(),
                "cpu_us": per_op(median(cpu.clone())), "cpu_us_range": spread(&cpu).map(per_op),
                "wall_us": per_op(median(wall)),
                "allocs": per_op(median(heap.iter().map(|h| h[0] as f64).collect())),
                "alloc_bytes": per_op(median(heap.iter().map(|h| h[1] as f64).collect())),
                "peak_extra_bytes": median(heap.iter().map(|h| h[2] as f64).collect()),
                "input_bytes": median(heap.iter().map(|h| h[3] as f64).collect()),
            });
            if !events.is_empty() {
                for (i, name) in counters::NAMES.iter().enumerate() {
                    let all: Vec<f64> = events.iter().map(|e| e[i] as f64).collect();
                    if i == 0 {
                        step["instructions_range"] = json!(spread(&all).map(per_op));
                    }
                    step[*name] = json!(per_op(median(all)));
                }
            }
            eprintln!("{case:28} {n:>9} {:>14.0} instr/op {:>12.2} us/op", step["instructions"].as_f64().unwrap_or(0.0), step["cpu_us"].as_f64().unwrap_or(0.0));
            let run = step["wall_us"].as_f64().unwrap_or(0.0) * ops as f64 / 1e6;
            spent.push([(began.elapsed().as_secs_f64() / step_samples as f64).max(run), run]);
            self.steps.push(step);
            if LIVE.load(Relaxed) > HEAP_LIMIT || PEAK.load(Relaxed) > HEAP_LIMIT {
                break;
            }
        }
    }
}

/// Steers the real window through `HEXU_UI_SCRIPT="idle=6,hover=4,scroll=4"` and prints what the frames of
/// each part cost the UI thread. The parts are listed in [`Script::drive`] and [`act`]. Seconds follow
/// the name.
///
/// `first_us` holds the whole frames from the one that takes the action in, `gaps_ms` the time from one
/// frame to the next while something moves, and `late` how many of them missed a refresh of the display.
///
/// `HEXU_UI_SLOW_FRAMES=3` also writes when each frame of more than 3 ms began and ended, to look only at
/// these in what `perf record -k CLOCK_MONOTONIC` saw, how many instructions it took and what it
/// painted.
/// Background heartbeat thread that periodically reports `Script` progress even if the UI thread
/// stalls or deadlocks.
struct ProgressHeartbeat {
    state: Arc<HeartbeatState>,
    stop: Option<crossbeam_channel::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct HeartbeatState {
    started: Instant,
    part_total: usize,
    part_idx: AtomicUsize,
    part_frames: AtomicU64,
    total_frames: AtomicU64,
    part_started_ms: AtomicU64,
    part_name: Mutex<String>,
    finished: AtomicBool,
}

impl ProgressHeartbeat {
    fn spawn(
        part_total: usize,
        interval: Duration,
        mut emit: impl FnMut(String) + Send + 'static,
    ) -> Option<Self> {
        let state = Arc::new(HeartbeatState {
            started: Instant::now(),
            part_total,
            part_idx: AtomicUsize::new(0),
            part_frames: AtomicU64::new(0),
            total_frames: AtomicU64::new(0),
            part_started_ms: AtomicU64::new(0),
            part_name: Mutex::new("starting".to_owned()),
            finished: AtomicBool::new(false),
        });
        let (stop_tx, stop_rx) = crossbeam_channel::bounded(0);
        let shared = Arc::clone(&state);
        let thread = std::thread::Builder::new()
            .name("hexu-ui-script-heartbeat".into())
            .spawn(move || {
                loop {
                    match stop_rx.recv_timeout(interval) {
                        Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            if shared.finished.load(Relaxed) {
                                break;
                            }
                            let idx = shared.part_idx.load(Relaxed);
                            let frames = shared.part_frames.load(Relaxed);
                            let total_frames = shared.total_frames.load(Relaxed);
                            let elapsed_ms = shared
                                .started
                                .elapsed()
                                .as_millis()
                                .min(u128::from(u64::MAX)) as u64;
                            let part_ms = elapsed_ms.saturating_sub(shared.part_started_ms.load(Relaxed));
                            let name = shared
                                .part_name
                                .try_lock()
                                .map(|guard| guard.clone())
                                .unwrap_or_else(|_| "busy".to_owned());
                            emit(format!(
                                "hexu-ui-script: heartbeat {}/{} {name} frames={frames} total_frames={total_frames} elapsed={:.1}s",
                                idx,
                                shared.part_total,
                                part_ms as f64 / 1000.0,
                            ));
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            state,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    fn on_part_start(&self, part_zero_based: usize, name: &str) {
        let now_ms = self
            .state
            .started
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        self.state.part_idx.store(part_zero_based + 1, Relaxed);
        self.state.part_frames.store(0, Relaxed);
        self.state.part_started_ms.store(now_ms, Relaxed);
        if let Ok(mut guard) = self.state.part_name.lock() {
            guard.clear();
            guard.push_str(name);
        }
    }

    fn on_frame(&self) {
        self.state.part_frames.fetch_add(1, Relaxed);
        self.state.total_frames.fetch_add(1, Relaxed);
    }

    fn finish(&mut self) {
        self.state.finished.store(true, Relaxed);
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ProgressHeartbeat {
    fn drop(&mut self) {
        self.finish();
    }
}

pub struct Script {
    parts: Vec<(String, f64)>,
    part: usize,
    began: Option<Instant>,
    step: u32,
    counters: Option<counters::Counters>,
    /// Layout, whole frame, thread CPU, and [`counters::NAMES`] of each frame of the part.
    frames: Vec<[f64; 8]>,
    cpu_us: f64,
    allocs: u64,
    allocs_seen: Vec<f64>,
    /// When the frame before began, and the time between frames that asked for the next at once.
    frame_at: Option<Instant>,
    gaps: Vec<f32>,
    refresh_ms: f32,
    /// From how many microseconds of CPU time a frame is listed, and when the last one began.
    slow_us: Option<f64>,
    /// The lines about them.
    slow: Vec<String>,
    /// What the panels of the frames of a part did.
    counts: std::collections::BTreeMap<String, u32>,
    frame_ns: u64,
    report: Vec<serde_json::Value>,
    progress: bool,
    heartbeat: Option<ProgressHeartbeat>,
}

/// The step in which a part acts. The costs of a frame are known two frames later.
const ACTS_AT: u32 = 4;

/// Does what the name of a part says, as in `key.ctrl+shift+k`, `text.word`, `view.Settings`,
/// `manager.next tab`,
/// `click.0.5.0.9`, `rclick.0.1.0.3`, `point.0.5.0.5`, `notch.0.5.0.5` and `drag.0.2.0.5.0.4.0.5`.
/// Places are shares of the window. Returns whether the name is one of these.
fn act(name: &str, step: u32, size: egui::Vec2, input: &mut egui::RawInput, state: &mut AppState) -> bool {
    use egui::{Event, Modifiers, PointerButton, pos2};
    let Some((verb, rest)) = name.split_once('.') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    let place = |at: usize| {
        // Two numbers with a point each.
        let number = |i: usize| format!("{}.{}", parts[i], parts[i + 1]).parse::<f32>().expect("a share");
        pos2(size.x * number(at * 4), size.y * number(at * 4 + 2))
    };
    let press = |pos, button, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    let since = step.saturating_sub(ACTS_AT);
    let acts = step == ACTS_AT;
    match verb {
        "key" if acts => {
            let mut modifiers = Modifiers::NONE;
            let mut key = None;
            for word in rest.split('+') {
                match word {
                    "ctrl" => (modifiers.ctrl, modifiers.command) = (true, true),
                    "shift" => modifiers.shift = true,
                    "alt" => modifiers.alt = true,
                    word => key = egui::Key::from_name(word),
                }
            }
            let key = key.unwrap_or_else(|| panic!("no key in {name}"));
            input.events.push(Event::ModifiersChanged(modifiers));
            for pressed in [true, false] {
                input.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
            }
            input.events.push(Event::ModifiersChanged(Modifiers::NONE));
        }
        "text" if acts => input.events.push(Event::Text(rest.to_owned())),
        "graph" if acts => {
            let n = rest.parse().expect("agent count");
            add_workspaces(state, n);
            populate_graph(state, n);
            crate::pane::changed();
        }
        // The Manager prompt with these words in it, as if they had just been said.
        "manager" if acts => {
            state.manager.dictation.open = true;
            state.manager.dictation.text = rest.to_owned();
        }
        "upstream" if acts => upstream_interop::act(rest, state),
        "view" if acts => {
            let view = serde_json::from_value(json!(rest)).unwrap_or_else(|_| panic!("no page {rest}"));
            state.open_view(view);
            crate::pane::changed();
        }
        "point" if acts => input.events.push(Event::PointerMoved(place(0))),
        "click" | "rclick" => {
            let button = if verb == "click" { PointerButton::Primary } else { PointerButton::Secondary };
            match since {
                0 if acts => input.events.push(Event::PointerMoved(place(0))),
                2 => input.events.push(press(place(0), button, true)),
                4 => input.events.push(press(place(0), button, false)),
                _ => {}
            }
        }
        "notch" if acts => {
            input.events.push(Event::PointerMoved(place(0)));
            input.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -3.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            });
        }
        // There and back again, a hundred frames each way.
        "drag" => match since {
            0 if acts => input.events.push(Event::PointerMoved(place(0))),
            0 => {}
            1 => input.events.push(press(place(0), PointerButton::Primary, true)),
            2..=201 => {
                let part = 1.0 - ((since - 1) as f32 / 100.0 - 1.0).abs();
                input.events.push(Event::PointerMoved(place(0) + (place(1) - place(0)) * part));
            }
            202 => input.events.push(press(place(0), PointerButton::Primary, false)),
            _ => {}
        },
        "key" | "text" | "view" | "point" | "notch" | "graph" | "upstream" => {}
        _ => return false,
    }
    true
}

/// Saves the next frame as `name` in the folder `HEXU_UI_SHOTS`.
fn save_picture(ctx: &egui::Context, name: String) {
    let folder = std::env::var_os("HEXU_UI_SHOTS").expect("HEXU_UI_SHOTS names a folder");
    let path = std::path::Path::new(&folder).join(name);
    ctx.request_screenshot(move |image| {
        let [width, height] = image.resolution().map(|n| n as u32);
        image::save_buffer(path, image.as_raw(), width, height, image::ColorType::Rgba8).expect("a picture");
    });
}

impl Script {
    pub fn from_env() -> Option<Self> {
        let script = std::env::var("HEXU_UI_SCRIPT").ok()?;
        let parts: Vec<(String, f64)> = script
            .split(',')
            .map(|part| {
                let (name, seconds) = part.split_once('=').expect("name=seconds");
                (name.to_owned(), seconds.parse().expect("seconds"))
            })
            .collect();
        let progress = std::env::var_os("HEXU_UI_SCRIPT_PROGRESS").is_some();
        let heartbeat = if progress {
            ProgressHeartbeat::spawn(parts.len(), Duration::from_secs(1), |line| eprintln!("{line}"))
        } else {
            None
        };
        Some(Self {
            parts,
            part: 0,
            began: None,
            step: 0,
            counters: None,
            frames: Vec::new(),
            cpu_us: 0.0,
            allocs: 0,
            allocs_seen: Vec::new(),
            frame_at: None,
            gaps: Vec::new(),
            refresh_ms: 1000.0 / 60.0,
            slow_us: std::env::var("HEXU_UI_SLOW_FRAMES").ok().map(|ms| ms.parse::<f64>().expect("milliseconds") * 1e3),
            slow: Vec::new(),
            frame_ns: 0,
            counts: std::collections::BTreeMap::new(),
            report: Vec::new(),
            progress,
            heartbeat,
        })
    }

    pub fn drive(&mut self, ctx: &egui::Context, input: &mut egui::RawInput, state: &mut AppState) {
        let last = state.frame_stats.frames.back().copied();
        let events = self.counters.as_ref().map_or([0; 4], counters::Counters::stop);
        let cpu_us = thread_cpu_us();
        let allocs = ALLOCS.load(Relaxed);
        let counts = crate::pane::take_counts();
        if self.slow_us.is_some_and(|slow| cpu_us - self.cpu_us > slow)
            && self.step >= ACTS_AT
            && let Some((name, _)) = self.parts.get(self.part)
        {
            let what: Vec<String> = counts.iter().map(|(what, n)| format!("{what} {n}")).collect();
            // Written at the end, as the disk can hold up the frame that writes.
            self.slow.push(format!("slow {} {} {name} {} {}", self.frame_ns, monotonic_ns(), events[0], what.join(", ")));
        }
        for (what, n) in counts {
            *self.counts.entry(what).or_default() += n;
        }
        let Some((name, seconds)) = self.parts.get(self.part).cloned() else {
            return;
        };
        if self.began.is_none() {
            if let Some(heartbeat) = &self.heartbeat {
                heartbeat.on_part_start(self.part, &name);
            }
            if self.progress {
                eprintln!("hexu-ui-script: start {}/{} {name} ({seconds}s)", self.part + 1, self.parts.len());
            }
        }
        if let Some(heartbeat) = &self.heartbeat {
            heartbeat.on_frame();
        }
        let began = *self.began.get_or_insert_with(Instant::now);
        let now = Instant::now();
        let before = self.frame_at.replace(now);
        // After a longer gap nothing moved.
        if self.step >= ACTS_AT
            && let Some(before) = before
            && now - before < std::time::Duration::from_millis(100)
        {
            self.gaps.push((now - before).as_secs_f32() * 1e3);
        }
        // The first frames still belong to the previous part.
        if self.step > 3 && let Some(last) = last {
            let [a, b, c, d] = events.map(|n| n as f64);
            self.frames.push([f64::from(last.layout_us), f64::from(last.total_us), cpu_us - self.cpu_us, a, b, c, d, f64::from(last.drawing_us)]);
            self.allocs_seen.push((allocs - self.allocs) as f64);
        }
        let upstream_phase = name.strip_prefix("upstream.");
        if let (Some(phase), Some(toast)) = (upstream_phase, &state.toast) {
            panic!("unexpected toast in {phase}: {}", toast.text());
        }
        if began.elapsed().as_secs_f64() >= seconds {
            if let Some(phase) = upstream_phase {
                upstream_interop::check(phase, state, ctx);
            }
            let elapsed = began.elapsed().as_secs_f64();
            let frame_count = self.frames.len();
            let counts = std::mem::take(&mut self.counts);
            self.finish_part(&name, elapsed, counts);
            if self.progress {
                eprintln!(
                    "hexu-ui-script: done {}/{} {name} frames={frame_count} elapsed={elapsed:.1}s",
                    self.part + 1,
                    self.parts.len(),
                );
            }
            self.part += 1;
            self.step = 0;
            self.began = None;
            if self.part == self.parts.len() {
                if let Some(heartbeat) = &mut self.heartbeat {
                    heartbeat.finish();
                }
                if self.progress {
                    eprintln!("hexu-ui-script: closing");
                }
                println!("{}", json!(self.report));
                self.slow.drain(..).for_each(|line| eprintln!("{line}"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        } else {
            self.step += 1;
        }
        input.focused = true;
        let (step, size) = (self.step as f32, input.screen_rect.unwrap_or(egui::Rect::NOTHING).size());
        if let Some(rate) = ctx.input(|i| i.viewport().monitor_refresh_rate).filter(|rate| *rate > 1.0) {
            self.refresh_ms = 1e3 / rate;
        }
        let is_action = act(&name, self.step, size, input, state);
        // `HEXU_UI_FILM=key.ctrl+K` saves the frames of such a part.
        if (ACTS_AT..ACTS_AT + 40).contains(&self.step) && std::env::var("HEXU_UI_FILM").is_ok_and(|film| film == name) {
            save_picture(ctx, format!("{}-film{:02}.png", self.part, self.step - ACTS_AT));
        }
        // Up and down between 0 and 1.
        let swing = 1.0 - ((step * 0.004) % 2.0 - 1.0).abs();
        let mut busy = true;
        match name.as_str() {
            "hover" => input.events.push(egui::Event::PointerMoved(egui::pos2(size.x * 0.45, size.y * (0.1 + 0.7 * swing)))),
            "sidebar" => input.events.push(egui::Event::PointerMoved(egui::pos2(120.0, size.y * (0.2 + 0.6 * swing)))),
            "scroll" => {
                input.events.push(egui::Event::PointerMoved(egui::pos2(size.x * 0.45, size.y * 0.5)));
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, if self.step / 120 % 2 == 0 { 30.0 } else { -30.0 }),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                });
            }
            "click_composer" => {
                let pos = egui::pos2(size.x * 0.45, size.y - 90.0);
                input.events.push(egui::Event::PointerMoved(pos));
                let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
                match self.step {
                    2 => input.events.push(button(true)),
                    3 => input.events.push(button(false)),
                    _ => {}
                }
            }
            // Into the message box, which takes a click first.
            "type" => {
                let pos = egui::pos2(size.x * 0.45, size.y - 90.0);
                let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
                match self.step {
                    1 => input.events.push(egui::Event::PointerMoved(pos)),
                    2 | 3 => input.events.push(button(self.step == 2)),
                    _ => {}
                }
                if self.step > 6 && self.step % 6 == 0 {
                    input.events.push(egui::Event::Text(["a", "word", " ", "is", " "][self.step as usize / 6 % 5].into()));
                }
            }
            // Saves a picture of kept parts, and one of the same window painted anew, after three
            // seconds in which a scroll can end. Takes four.
            "shot" => {
                let save = |kind: &str| save_picture(ctx, format!("{}-{kind}.png", self.part));
                match self.step {
                    180 => save("kept"),
                    184 => crate::pane::keep(false),
                    186 => save("anew"),
                    190 => crate::pane::keep(true),
                    _ => {}
                }
            }
            // `idle` and actions draw only what the app itself asks for.
            _ => busy = self.step <= ACTS_AT + 1 || name.starts_with("drag."),
        }
        if !busy {
            // Every non-busy part (including `warm`, `idle`, and actions) must wake to finish even
            // if nothing in the app is animating.
            let left = seconds - began.elapsed().as_secs_f64();
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.001)));
        }
        if busy {
            ctx.request_repaint();
        }
        let _ = is_action;
        self.cpu_us = thread_cpu_us();
        self.frame_ns = monotonic_ns();
        self.allocs = ALLOCS.load(Relaxed);
        if self.counters.is_none() {
            self.counters = counters::Counters::open();
        }
        if let Some(counters) = &self.counters {
            counters.start();
        }
    }

    fn finish_part(&mut self, name: &str, seconds: f64, why: std::collections::BTreeMap<String, u32>) {
        let frames = std::mem::take(&mut self.frames);
        let of = |i: usize| crate::frame_stats::percentiles(frames.iter().map(|f| f[i] as f32));
        let allocs = crate::frame_stats::percentiles(std::mem::take(&mut self.allocs_seen).into_iter().map(|n| n as f32));
        let gaps = std::mem::take(&mut self.gaps);
        let refresh = self.refresh_ms;
        let late = gaps.iter().filter(|gap| **gap > refresh * 1.5).count();
        let slowest = frames.iter().enumerate().max_by(|a, b| a.1[1].total_cmp(&b.1[1])).map(|(at, _)| at);
        let first: Vec<f64> = frames.iter().skip(1).take(12).map(|f| f[1].round()).collect();
        let mut part = json!({
            "part": name, "frames": frames.len(), "fps": frames.len() as f64 / seconds,
            "layout_us": of(0), "total_us": of(1), "thread_cpu_us": of(2), "drawing_us": of(7),
            "allocs": allocs, "why": why,
            "first_us": first, "slowest": slowest, "gaps_ms": crate::frame_stats::percentiles(gaps.iter().copied()),
            "asked": gaps.len(), "late": late,
        });
        for (i, name) in counters::NAMES.iter().enumerate() {
            part[*name] = json!(of(3 + i));
        }
        self.report.push(part);
    }
}

/// An app without a window, whose daemon is a text away.
struct App {
    ctx: egui::Context,
    state: AppState,
    daemon: Replay,
    time: f64,
}

impl App {
    fn new() -> Self {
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
        theme::apply_theme(&ctx, ThemeKind::PaseoDark, &text_rendering);
        let (daemon, event_rx) = Replay::new();
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut config = AppConfig::default();
        // It would look through the real home folder.
        config.builtin_plugin_uis.cleanup = false;
        // These show measured values.
        config.show_fps_hud &= !NONE_RUNS.load(Relaxed);
        config.show_cpu_use &= !NONE_RUNS.load(Relaxed);
        let client = Some(DaemonClientHandle { cmd_tx, event_rx });
        let mut state = AppState::new(String::new(), None, ThemeKind::PaseoDark, text_rendering, client, config);
        state.panes = crate::pane::Panes::for_renderer();
        Self { ctx, state, daemon, time: 1.0 }
    }

    /// `n` workspaces in 16 projects with one agent each.
    fn with_workspaces(n: usize) -> Self {
        let mut app = Self::new();
        app.add_workspaces(n);
        app.settle();
        app
    }

    fn add_workspaces(&mut self, n: usize) {
        add_workspaces(self.state(), n);
    }

    /// One workspace with the first tab selected and the others in a collapsed group.
    fn with_tabs(n: usize) -> Self {
        let mut app = Self::new();
        app.add_workspaces(1);
        let state = app.state();
        let group = state.tab_groups.create_group(None, None);
        let group = state.tab_groups.get_mut(&group).unwrap();
        group.collapsed = true;
        state.open_tabs.push("ag-0".into());
        for i in 1..n {
            let mut snap: AgentSnapshot = serde_json::from_value(agent(i, i)).unwrap();
            snap.workspace_id = Some("wks_0".into());
            group.members.push(snap.id.clone());
            state.open_tabs.push(snap.id.clone());
            state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
        }
        group.members.reverse();
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state.timelines.insert("ag-0".into(), history(3));
        state.select_agent("ag-0".into());
        app
    }

    /// The graph of `n` agents that have found their places, half of them written to by others.
    fn with_graph(n: usize) -> Self {
        let mut app = Self::with_workspaces(n);
        populate_graph(app.state(), n);
        // Another thread draws the textures. The time stands still until then, or the picture would
        // depend on how long that takes.
        let began = app.time;
        while !app.state.graph.view.is_ready() {
            app.time = began;
            app.frame(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.time = began;
        while app.state.graph.galaxy.is_settling() {
            app.frame(Vec::new());
        }
        // The time line ends at the same time in every run.
        app.state.graph.galaxy.measure_activity(1_796_200_000);
        // The camera comes to rest and starts to turn around everything.
        for _ in 0..300 {
            app.frame(Vec::new());
        }
        app
    }

    /// `n` agents as on a busy host: two in five are active, and one project of 48 has two in five.
    fn with_archive(n: usize) -> Self {
        use crate::agent_graph::HistoryRead;
        let active = n * 2 / 5;
        let mut app = Self::with_workspaces(active);
        let project = |i: usize| format!("Project {}", if i % 5 < 2 { 0 } else { i * 31 % 48 });
        for i in 0..n {
            let mut value = agent(i, i);
            let archived = i >= active;
            if archived {
                value["archivedAt"] = json!(STAMP);
            }
            let snap: AgentSnapshot = serde_json::from_value(value).expect("agent");
            let mut entry = AgentEntry::from_snapshot(snap, None);
            entry.project_label = project(i);
            if archived {
                app.state().graph.add_archived([entry]);
            } else {
                app.state().agents.insert(entry.snapshot.id.clone(), entry);
            }
            let read = HistoryRead { entries: 40 + (i * 7919 % 4000) as u64, ..Default::default() };
            app.state().graph.learn(format!("ag-{i}"), Some(read));
        }
        app.settle();
        app
    }

    /// One agent with `rows` rows of history on screen.
    fn with_history(rows: usize) -> Self {
        let mut app = Self::with_workspaces(4);
        app.state().select_agent("ag-0".into());
        app.state().timelines.insert("ag-0".into(), history(rows));
        app.settle();
        app
    }

    /// Two tabs with `rows` rows each. The first is on screen, and the second was before if `seen`.
    fn with_two_tabs(rows: usize, seen: bool) -> Self {
        let mut app = Self::with_workspaces(4);
        for id in ["ag-0", "ag-1"] {
            app.state().timelines.insert(id.into(), history(rows));
        }
        for id in ["ag-0", "ag-1", "ag-0"] {
            if seen || id == "ag-0" {
                app.state().select_agent(id.into());
                app.settle();
            }
        }
        app
    }

    /// The page that imports sessions, with `n` of them.
    fn with_import(n: usize) -> Self {
        let mut app = Self::new();
        let state = app.state();
        let info = json!({ "features": { "importSessionSearch": true } });
        state.connection = ConnectionState::Connected(serde_json::from_value(info).expect("server info"));
        state.providers = vec![ProviderSnapshotEntry { provider: "claude".into(), ..Default::default() }];
        state.open_view(ActiveView::ImportSessions);
        app.settle();
        let entries: Vec<_> = (0..n).map(|i| json!({
            "providerId": "claude", "providerHandleId": format!("s{i}"), "cwd": format!("/home/dev/project-{}", i % 40),
            "title": format!("Task {}: tidy up part {i} of the export", i * 31 % 977),
            "firstPromptPreview": "Tidy up the export", "lastPromptPreview": format!("Now the tests of part {i} as well, and tell me what they miss"),
            "lastActivityAt": stamp(i),
        })).collect();
        let generation = app.state.session_import.generation;
        app.state().take_importable("claude", generation, Ok(json!({ "entries": entries })));
        app.settle();
        assert_eq!(app.state.session_import.rows().len(), n);
        app
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.paint(events, |primitives| {
            std::hint::black_box(primitives.len());
        });
    }

    fn paint(&mut self, events: Vec<egui::Event>, see: impl FnOnce(&[egui::ClippedPrimitive])) {
        self.time += 0.016;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut frame = crate::render_cache::render_frame(&self.ctx, input, &mut self.state);
        see(frame.primitives);
        frame.textures_delta.clear();
    }

    /// Mutable state for setup without daemon or user events.
    fn state(&mut self) -> &mut AppState {
        crate::pane::changed();
        &mut self.state
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(Vec::new());
        }
    }

    /// Takes one message from the daemon up to the changed state.
    fn receive(&mut self, message: &str) {
        self.daemon.receive(message, &self.ctx);
        self.state.drain_daemon_events(&self.ctx);
    }
}

/// Moves the heap of this process to swap, as the kernel does with an idle one when memory is short.
/// Locked memory stays.
#[cfg(target_os = "linux")]
fn page_out_heap() {
    let maps = std::fs::read_to_string("/proc/self/maps").expect("the memory map");
    for line in maps.lines() {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        let heap = fields.len() == 5 || fields.get(5) == Some(&"[heap]");
        if fields[1] != "rw-p" || !heap {
            continue;
        }
        let (from, to) = fields[0].split_once('-').expect("a range");
        let [from, to] = [from, to].map(|at| usize::from_str_radix(at, 16).expect("an address"));
        // SAFETY: the call keeps the contents. It fails for memory that is locked or gone.
        unsafe { libc::madvise(from as *mut libc::c_void, to - from, libc::MADV_PAGEOUT) };
    }
}

fn stamp(i: usize) -> String {
    format!("2026-12-{:02}T{:02}:{:02}:{:02}.000Z", 1 + i / 86_400 % 27, i / 3_600 % 24, i / 60 % 60, i % 60)
}

/// `at` orders by time. It differs from `i` so that names and times do not sort alike.
fn workspace(i: usize, at: usize) -> serde_json::Value {
    json!({
        "id": format!("wks_{i}"), "name": format!("ws-{i}"), "projectId": format!("proj-{}", i % 16),
        "projectDisplayName": format!("Project {}", i % 16), "projectRootPath": format!("/home/user/projects/repo-{}", i % 16),
        "workspaceDirectory": format!("/home/user/projects/repo-{}/ws-{i}", i % 16), "workspaceKind": "worktree",
        "status": "done", "createdAt": stamp(at * 7919 % 1_000_003), "updatedAt": stamp(at * 7919 % 1_000_003),
    })
}

fn agent(i: usize, at: usize) -> serde_json::Value {
    json!({
        "id": format!("ag-{i}"), "provider": "claude", "cwd": format!("/home/user/projects/repo-{}/ws-{i}", i % 16),
        "workspaceId": format!("wks_{i}"), "status": if i % 10 == 0 && !NONE_RUNS.load(Relaxed) { "running" } else { "idle" }, "model": "claude-sonnet-4-5",
        "title": format!("Task {} of the {i}th run", i * 31 % 977), "createdAt": stamp(at * 7919 % 1_000_003), "updatedAt": stamp(at * 7919 % 1_000_003),
        "lastUsage": { "inputTokens": 27012, "outputTokens": 1988, "contextWindowMaxTokens": 200000, "contextWindowUsedTokens": 90000 },
    })
}

fn session(kind: &str, payload: &serde_json::Value) -> String {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } }).to_string()
}

fn item(value: serde_json::Value) -> TimelineItem {
    serde_json::from_value(value).expect("timeline item")
}

/// Turns of a question, three tool calls and an answer.
fn history_item(i: usize) -> TimelineItem {
    let turn = i / 5;
    match i % 5 {
        0 => item(json!({ "type": "user_message", "text": format!("Turn {turn}: look into the slow start.") })),
        call @ 1..=3 => item(json!({
            "type": "tool_call", "callId": format!("call-{turn}-{call}"), "name": "Bash", "status": "completed",
            "detail": { "type": "shell", "command": format!("cargo test --release part_{turn}"), "output": "ok\n" },
        })),
        _ => item(json!({
            "type": "assistant_message", "messageId": format!("m-{turn}"),
            "text": format!("### Turn {turn}\n\n- Cached **layouts** and `lookups`\n- Fewer allocations\n\n```rust\nfn part(n: usize) -> usize {{ n * 2 }}\n```"),
        })),
    }
}

fn history(rows: usize) -> AgentTimeline {
    let mut timeline = AgentTimeline::new("ag-0");
    timeline.loaded = true;
    for i in 0..rows {
        timeline.push_item(history_item(i), STAMP, Some(i as u64));
    }
    timeline
}

fn tool_history(bytes: usize) -> AgentTimeline {
    let mut timeline = history(1);
    let tool = item(json!({
        "type": "tool_call", "callId": "worker", "name": "Task", "status": "running",
        "detail": { "type": "sub_agent", "description": "Check the build", "output": "x".repeat(bytes) },
    }));
    timeline.push_item(tool, STAMP, Some(1));
    timeline
}

fn document(block: &str, bytes: usize, open: &str) -> String {
    let mut text = open.to_owned();
    while text.len() < bytes {
        text.push_str(block);
    }
    text.truncate(bytes.max(open.len()));
    text
}

const PROSE: &str = "## Section\n\nParagraph with **bold** and `inline_code` tokens that runs on for a while.\n\n- one item\n- another item\n\n";
const CODE: &str = "    let total: u64 = values.iter().map(|v| v.len() as u64).sum(); // adds up\n";
const TABLE: &str = "| `name` | a value that is **bold** | 12,345 |\n";
/// Size of a streamed delta. Providers send a few words at a time.
const DELTA: usize = 48;

/// Runs all cases or comma-separated prefixes in `only`, optionally with a size as in `frame.hover=100`.
pub fn run(only: &str) {
    const TO_100K: [usize; 6] = [1, 10, 100, 1_000, 10_000, 100_000];
    const TO_10K: [usize; 5] = [1, 10, 100, 1_000, 10_000];
    const TO_1M: [usize; 7] = [1, 10, 100, 1_000, 10_000, 100_000, 1_000_000];
    let only = only.split(',').filter(|o| !o.is_empty());
    let only = only.map(|o| match o.split_once('=') {
        Some((case, size)) => (case.to_owned(), Some(size.parse().expect("a size"))),
        None => (o.to_owned(), None),
    });
    let mut bench = Bench { only: only.collect(), profiler: Profiler::open(), steps: Vec::new() };
    let one = |_: usize| 1;
    load_grammar();

    bench.sweep("sort.agents", "agents", &TO_100K, one, App::with_workspaces, |app, _| app.state().rebuild_sorted_agents());
    bench.sweep("sort.workspaces", "workspaces", &TO_100K, one, App::with_workspaces, |app, _| {
        app.state().rebuild_sorted_workspaces();
    });
    bench.sweep("sort.sidebar", "workspaces", &TO_100K, one, App::with_workspaces, |app, _| {
        let mut tree = std::mem::take(&mut app.state().sidebar_tree);
        tree.mark_dirty();
        tree.ensure_fresh(&app.state, true);
        app.state().sidebar_tree = tree;
    });
    bench.sweep("sort.empty", "workspaces and empty projects", &TO_10K, one, |n| {
        let mut app = App::with_workspaces(n);
        app.state().sidebar_grouping = crate::state::SidebarGrouping::ByProject;
        app.state().empty_projects = (0..n).map(|i| crate::protocol::ProjectDescriptor {
            project_id: format!("empty-{i}"),
            project_root_path: format!("/projects/empty-{i}"),
            project_display_name: format!("Empty {i}"),
            ..Default::default()
        }).collect();
        app
    }, |app, _| {
        let mut tree = std::mem::take(&mut app.state().sidebar_tree);
        tree.mark_dirty();
        tree.ensure_fresh(&app.state, true);
        app.state().sidebar_tree = tree;
    });
    bench.sweep("subagents.chain", "agents", &[10, 100, 1_000], one, |n| {
        (0..n).map(|i| {
            let snapshot = AgentSnapshot {
                id: format!("agent-{i:08}"),
                status: "running".into(),
                labels: i.checked_sub(1).map(|p| [(crate::subagents::PARENT_LABEL.into(), format!("agent-{p:08}"))].into()),
                ..Default::default()
            };
            (snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None))
        }).collect()
    }, |agents, _| {
        std::hint::black_box(crate::subagents::Subagents::new(agents));
    });
    bench.sweep("tool.status", "retained bytes", &[1_024, 65_536, 4_194_304], |_| 32, |n| {
        let updates: Vec<_> = (0..32).map(|_| item(json!({
            "type": "tool_call", "callId": "worker", "name": "Task", "status": "running"
        }))).collect();
        (tool_history(n), updates)
    }, |(timeline, updates), _| {
        for update in updates.drain(..) {
            timeline.push_item(update, STAMP, None);
        }
        std::hint::black_box(timeline);
    });

    bench.sweep("message.agent", "messages", &TO_100K, |n| n, |_| App::with_workspaces(1), |app, n| {
        let message = session("agent_update", &json!({ "kind": "upsert", "agent": agent(0, 1) }));
        for _ in 0..n {
            app.daemon.receive(&message, &app.ctx);
        }
    });
    let update = |kind: &'static str| {
        move |app: &mut App, _: usize| {
            for i in 0..8 {
                let payload = match kind {
                    "agent_update" => json!({ "kind": "upsert", "agent": agent(0, i + 1) }),
                    _ => json!({ "kind": "upsert", "workspace": workspace(0, i + 1) }),
                };
                app.receive(&session(kind, &payload));
                app.frame(Vec::new());
            }
        }
    };
    bench.sweep("update.agent", "agents", &TO_100K, |_| 8, App::with_workspaces, update("agent_update"));
    bench.sweep("update.workspace", "workspaces", &TO_100K, |_| 8, App::with_workspaces, update("workspace_update"));

    bench.sweep("history.load", "rows", &TO_1M, |n| n, |n| (0..n).map(history_item).collect::<Vec<_>>(), |items, _| {
        let mut timeline = AgentTimeline::new("ag-0");
        timeline.loaded = true;
        for (i, item) in items.drain(..).enumerate() {
            timeline.push_item(item, STAMP, Some(i as u64));
        }
        std::hint::black_box(timeline.rows.len());
    });
    // Agent streams at end of `n`-row conversation.
    bench.sweep("stream.after_history", "rows", &TO_100K, |_| 16, App::with_history, |app, n| {
        for i in 0..16 {
            let item = json!({ "type": "assistant_message", "messageId": "live", "text": "a few more words " });
            let event = json!({ "type": "timeline", "item": item });
            let seq = n + i + 1;
            app.receive(&session("agent_stream", &json!({ "agentId": "ag-0", "timestamp": STAMP, "epoch": "e", "seq": seq, "event": event })));
            app.frame(Vec::new());
        }
    });
    for (case, block, open) in [("stream.prose", PROSE, ""), ("stream.code", CODE, "```rust\n"), ("stream.table", TABLE, "| a | b | c |\n|---|---|---|\n")] {
        let deltas = |n: usize| n.div_ceil(DELTA);
        bench.sweep(case, "bytes", &[100, 1_000, 10_000, 100_000, 1_000_000], deltas, |n| (App::with_history(0), document(block, n, open)), |(app, text), _| {
            for part in text.as_bytes().chunks(DELTA) {
                let text = std::str::from_utf8(part).expect("ASCII");
                if let Some(timeline) = app.state().timelines.get_mut("ag-0") {
                    timeline.push_item(item(json!({ "type": "assistant_message", "messageId": "live", "text": text })), STAMP, None);
                }
                app.frame(Vec::new());
            }
        });
    }

    bench.sweep("tabs.grouped", "tabs", &TO_10K, one, App::with_tabs, |app, _| {
        std::hint::black_box(app.state.visual_workspace_tabs());
    });
    bench.sweep("tabs.broadcast", "tabs", &TO_10K, one, App::with_tabs, |app, _| {
        app.state.set_broadcast_targets(app.state.open_tabs.clone());
    });
    bench.sweep("tabs.close_others", "tabs", &TO_10K, one, App::with_tabs, |app, _| {
        app.state.close_other_tabs("ag-0");
    });
    bench.sweep("sort.one_workspace", "agents", &TO_100K, one, App::with_tabs, |app, _| {
        app.state.rebuild_sorted_agents();
    });

    // The first frame after a click on another tab.
    let switch = |app: &mut App, _: usize| {
        app.state().select_agent("ag-1".into());
        app.frame(Vec::new());
    };
    bench.sweep("switch.seen", "rows", &TO_10K, one, |n| App::with_two_tabs(n, true), switch);
    bench.sweep("switch.new", "rows", &TO_10K, one, |n| App::with_two_tabs(n, false), switch);
    #[cfg(target_os = "linux")]
    bench.sweep("switch.swapped", "rows", &TO_10K, one, |n| {
        let app = App::with_two_tabs(n, true);
        page_out_heap();
        app
    }, switch);
    #[cfg(target_os = "linux")]
    {
        assert!(crate::perf::keep_in_memory() || !bench.runs("switch.kept"), "needs ulimit -l unlimited");
        bench.sweep("switch.kept", "rows", &TO_10K, one, |n| {
            let app = App::with_two_tabs(n, true);
            page_out_heap();
            app
        }, switch);
        crate::perf::release_memory();
    }

    // Frames that the pointer or the wheel keeps from being replayed.
    bench.sweep("frame.hover", "rows", &TO_100K, |_| 16, App::with_history, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 200.0 + 24.0 * i as f32))]);
        }
    });
    // The first frame of a page that this run did not show before, with `n` agents.
    for (case, view) in [
        ("first.graph", ActiveView::AgentGraph),
        ("first.board", ActiveView::BetterPaseoTasks),
        ("first.settings", ActiveView::Settings),
        ("first.yolo", ActiveView::Yolo),
    ] {
        bench.sweep(case, "agents", &[750], |_| 1, |n| {
            let mut app = App::with_archive(n);
            app.state().select_agent("ag-0".into());
            app.settle();
            app
        }, |app, _| {
            app.state().open_view(view);
            app.frame(Vec::new());
        });
    }
    // Live `n`-row turn viewed at bottom.
    bench.sweep("frame.long_turn", "rows", &[1, 10, 100, 1_000, 10_000], |_| 16, |n| {
        let mut app = App::with_workspaces(4);
        app.state().select_agent("ag-0".into());
        let mut timeline = AgentTimeline::new("ag-0");
        timeline.loaded = true;
        for i in 0..n {
            // Every fifth item is a message of the user. Only the first of them is taken.
            let at = if i == 0 { 0 } else { i + (i - 1) / 4 };
            timeline.push_item(history_item(at), STAMP, Some(i as u64));
        }
        app.state().timelines.insert("ag-0".into(), timeline);
        app.settle();
        app
    }, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 200.0 + 24.0 * i as f32))]);
        }
    });
    for (case, draft) in [("frame.split_empty", ""), ("frame.mention", "@"), ("frame.partial", "@task")] {
        bench.sweep(case, "agents", &TO_100K, |_| 4, |n| {
            let mut app = App::with_workspaces(n);
            app.state().select_agent("ag-0".into());
            if draft.is_empty() {
                use crate::tabs_layout::{SplitAxis, SplitLayout};
                app.state().split_layout = Some(SplitLayout::new_split(Some("ag-0".into()), None, SplitAxis::Horizontal));
            } else {
                app.state().focus_composer = true;
                app.settle();
                app.frame(vec![egui::Event::Text(draft.into())]);
            }
            app.settle();
            assert_eq!(app.state().listed_agent_ids.len(), n);
            if !draft.is_empty() && n > 1 {
                assert!(ui::completions::is_open(&app.ctx));
            }
            app
        }, |app, _| {
            for i in 0..4 {
                app.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 240.0 + i as f32))]);
            }
        });
    }
    // A message of n characters is written.
    bench.sweep("compose.type", "characters", &[1, 10, 100, 1_000, 3_000], |n| n, |_| {
        let mut app = App::with_history(10);
        app.state().focus_composer = true;
        app.settle();
        app
    }, |app, n| {
        for i in 0..n {
            app.frame(vec![egui::Event::Text(["a", "word", " ", "is", " "][i % 5].into())]);
        }
        assert!(app.state().composer_text.len() >= n);
    });
    bench.sweep("frame.scroll", "rows", &TO_100K, |_| 16, App::with_history, |app, _| {
        app.frame(vec![egui::Event::PointerMoved(egui::pos2(700.0, 400.0))]);
        for _ in 0..16 {
            app.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 40.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            }]);
        }
    });
    bench.sweep("frame.sidebar", "workspaces", &TO_100K, |_| 16, App::with_workspaces, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(120.0, 260.0 + 20.0 * i as f32))]);
        }
    });
    bench.sweep("frame.board", "agents", &TO_100K, |_| 16, |n| {
        let mut app = App::with_workspaces(n);
        app.state().open_view(ActiveView::BetterPaseoTasks);
        app.settle();
        app
    }, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 200.0 + 24.0 * i as f32))]);
        }
    });

    bench.sweep("frame.import", "sessions", &[10, 100, 1_000, 10_000], |_| 16, App::with_import, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(700.0, 260.0 + 30.0 * i as f32))]);
        }
    });
    bench.sweep("import.type", "sessions", &[10, 100, 1_000, 10_000], |_| 4, App::with_import, |app, _| {
        for text in ["t", "ta", "tas", "task"] {
            app.state().session_import.query = text.to_owned();
            app.state.session_import.typed();
            app.frame(Vec::new());
        }
    });
    bench.sweep("frame.graph", "agents", &[10, 100, 300, 1_000], |_| 16, App::with_graph, |app, _| {
        for _ in 0..16 {
            app.frame(Vec::new());
        }
    });

    let palette = |n: usize| {
        let mut app = App::with_workspaces(n);
        app.state().explorer.files = (0..n).map(|i| file(&format!("src/part_{}/module_{i}.rs", i % 40))).collect();
        app.state().command_center.open_with_scope(CommandScope::All);
        app.settle();
        app
    };
    bench.sweep("palette.idle", "workspaces and files", &TO_100K, |_| 4, palette, |app, _| {
        for _ in 0..4 {
            app.frame(Vec::new());
        }
    });
    bench.sweep("palette.type", "workspaces and files", &TO_100K, |_| 4, palette, |app, _| {
        for key in ["t", "a", "s", "k"] {
            app.frame(vec![egui::Event::Text(key.into())]);
        }
        assert_eq!(app.state().command_center.query, "task");
    });

    bench.sweep("find.type", "rows", &TO_100K, |_| 4, |n| {
        let mut app = App::with_history(n);
        app.state().find.open();
        app.settle();
        app
    }, |app, _| {
        for key in ["t", "u", "r", "n"] {
            app.frame(vec![egui::Event::Text(key.into())]);
        }
        assert_eq!(app.state().find.query, "turn");
    });
    bench.sweep("find.idle", "rows", &TO_100K, |_| 16, |n| {
        let mut app = App::with_history(n);
        app.state().find.open();
        app.state().find.query = "turn".into();
        app.settle();
        app
    }, |app, _| {
        for i in 0..16 {
            app.frame(vec![egui::Event::PointerMoved(egui::pos2(500.0, 200.0 + 24.0 * i as f32))]);
        }
    });

    bench.sweep("ui.galley", "lookups", &TO_1M, |n| n, |_| App::new(), |app, n| {
        let labels: Vec<String> = (0..64).map(|i| format!("Workspace label #{i:02}")).collect();
        let color = app.state().palette.foreground;
        let mut out = app.ctx.run_ui(egui::RawInput::default(), |ui| {
            ui::widgets::begin_frame(ui.ctx());
            let font = theme::ui_font(fastframe_fonts::Weight::Regular, 13.0);
            for i in 0..n {
                std::hint::black_box(ui::widgets::cached_no_wrap_galley(ui.painter(), &labels[i & 63], font.clone(), color));
            }
        });
        out.textures_delta.clear();
    });
    let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cpu = cpu.lines().find_map(|l| l.strip_prefix("model name")).map(|l| l.trim_start_matches([' ', '\t', ':']).to_owned());
    let report = json!({
        "cpu": cpu, "profile": if cfg!(debug_assertions) { "debug" } else { "optimized" },
        "counters": counters::Counters::open().is_some(), "steps": bench.steps,
    });
    println!("{report:#}");
}

/// Whether the hashes of frames are printed.
pub fn is_digest() -> bool {
    NONE_RUNS.load(Relaxed)
}

/// Waits for the syntax-highlighting loader thread.
fn load_grammar() {
    while !crate::highlight::prepare("rust", CODE, None) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Runs a scene in a thread of its own, so that no motion goes on from the one before.
fn alone(scene: impl FnOnce() + Send) {
    std::thread::scope(|s| {
        let thread = std::thread::Builder::new().stack_size(16 << 20).spawn_scoped(s, scene);
        thread.expect("thread").join().expect("scene");
    });
}

/// Prints `scene frame hash` for every frame of every scene. A hash covers where and in what colour
/// each triangle shows. It does not cover where in the font atlas a glyph is, which depends on what
/// came before, nor how triangles are batched and ordered.
pub fn digest() {
    NONE_RUNS.store(true, Relaxed);
    load_grammar();
    let wheel = |y: f32| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, y),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    };
    let pointer = |x: f32, y: f32| egui::Event::PointerMoved(egui::pos2(x, y));
    let key = |key: egui::Key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    let text = |t: &str| egui::Event::Text(t.to_owned());
    // Lists what is painted in one frame, as in `HEXU_UI_DIGEST_FRAME="find 12"`.
    let listed = std::env::var("HEXU_UI_DIGEST_FRAME").unwrap_or_default();
    let mut count = std::collections::BTreeMap::<String, usize>::new();
    let mut show = |scene: &str, app: &mut App, events: Vec<egui::Event>| {
        let mut sum = 0_u64;
        let frame = count.entry(scene.to_owned()).or_default();
        let is_listed = listed == "all" || listed == format!("{scene} {frame}");
        if listed == "all" {
            println!("{scene} {frame}");
        }
        app.paint(events, |primitives| {
            for primitive in primitives {
                let clip = primitive.clip_rect;
                if let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive {
                    if is_listed {
                        for corners in mesh.indices.as_chunks::<3>().0 {
                            let corners = [0, 1, 2].map(|at| &mesh.vertices[corners[at] as usize]);
                            let bounds = egui::Rect::from_points(&corners.map(|v| v.pos));
                            println!("  {clip:?} {bounds:?} {:?}", corners[0].color);
                        }
                    }
                    for corners in mesh.indices.as_chunks::<3>().0 {
                        let corners = [0, 1, 2].map(|at| &mesh.vertices[corners[at] as usize]);
                        let bounds = egui::Rect::from_points(&corners.map(|v| v.pos)).intersect(clip);
                        if !bounds.is_positive() {
                            continue;
                        }
                        let mut hasher = DefaultHasher::new();
                        for at in [bounds.min, bounds.max].into_iter().chain(corners.map(|v| v.pos)) {
                            // Off the usual fractions, where a rounding error would show.
                            [at.x, at.y].map(|v| v.mul_add(8.0, 0.313).floor() as i32).hash(&mut hasher);
                        }
                        corners.map(|v| v.color).hash(&mut hasher);
                        sum = sum.wrapping_add(hasher.finish());
                    }
                }
            }
        });
        println!("{scene} {frame} {sum:016x}");
        *frame += 1;
    };

    if std::env::var("HEXU_UI_SCENES").as_deref() == Ok("Spydr.Loaded") {
        alone(|| {
            let mut app = render::scene("Spydr.Loaded");
            for i in 0..120 {
                show("Spydr.Loaded", &mut app, vec![pointer(576.0, 110.0 + i as f32 * 4.0)]);
                assert_eq!(app.state.spydr.tasks().len(), 341);
            }
        });
    }

    for display in crate::config::ChatDisplay::ALL {
        for steps in crate::config::AgentStepsLevel::ALL {
            alone(|| {
                let mut app = App::with_history(203);
                app.state().config.chat_display = display;
                app.state().config.better_paseo.enabled = true;
                app.state().config.better_paseo.agent_steps = steps;
                let scene = format!("chat.{display:?}.{steps:?}");
                show(&scene, &mut app, vec![pointer(700.0, 400.0)]);
                for i in 0..24 {
                    show(&scene, &mut app, vec![wheel(if i % 6 == 5 { -90.0 } else { 160.0 })]);
                }
            });
        }
    }
    for (scene, block, open) in [("stream.prose", PROSE, ""), ("stream.code", CODE, "Text\n\n```rust\n"), ("stream.table", TABLE, "| a | b | c |\n|---|---|---|\n"), ("stream.mixed", MIXED, "")] {
        alone(|| {
            let mut app = App::with_history(3);
            for part in document(block, 4_000, open).as_bytes().chunks(DELTA - 1) {
                let part = String::from_utf8_lossy(part);
                if let Some(timeline) = app.state().timelines.get_mut("ag-0") {
                    timeline.push_item(item(json!({ "type": "assistant_message", "messageId": "live", "text": part })), STAMP, None);
                }
                show(scene, &mut app, Vec::new());
            }
            app.state().config.code_font_size = 17.0;
            show(scene, &mut app, Vec::new());
            for _ in 0..8 {
                show(scene, &mut app, vec![pointer(700.0, 400.0), wheel(200.0)]);
            }
        });
    }
    for sort in crate::config::SidebarSort::ALL {
        alone(|| {
            let mut app = App::with_workspaces(90);
            app.state().config.sidebar_sort = sort;
            let scene = format!("sidebar.{sort:?}");
            for i in 0..12 {
                let (kind, payload) = if i % 2 == 0 {
                    ("agent_update", json!({ "kind": "upsert", "agent": agent(i * 7, i * 1000) }))
                } else {
                    ("workspace_update", json!({ "kind": "upsert", "workspace": workspace(i * 5, i * 900) }))
                };
                app.receive(&session(kind, &payload));
                show(&scene, &mut app, vec![pointer(120.0, 260.0 + 20.0 * i as f32)]);
            }
            for _ in 0..6 {
                show(&scene, &mut app, vec![wheel(-150.0)]);
            }
        });
    }
    alone(|| {
        let mut app = App::with_tabs(360);
        for collapsed in [true, false, true] {
            app.state().tab_groups.groups[0].collapsed = collapsed;
            for i in 0..6 {
                show("tabs", &mut app, vec![pointer(360.0 + 60.0 * i as f32, 20.0), wheel(-80.0)]);
            }
        }
    });
    for scope in CommandScope::ALL {
        alone(|| {
            let mut app = App::with_workspaces(60);
            app.state().explorer.files = (0..50).map(|i| file(&format!("src/part_{}/module_{i}.rs", i % 7))).collect();
            app.state().command_center.open_with_scope(scope);
            let scene = format!("palette.{scope:?}");
            for events in [vec![], vec![key(egui::Key::ArrowDown)], vec![text("t")], vec![text("a")], vec![text("s")], vec![key(egui::Key::ArrowDown)], vec![text("k")], vec![pointer(640.0, 400.0), wheel(-200.0)], vec![text(" 7")], vec![text("zzz")]] {
                show(&scene, &mut app, events);
            }
        });
    }
    alone(|| {
        let mut app = App::with_history(123);
        app.state().find.open();
        for events in [vec![], vec![text("t")], vec![text("u")], vec![text("rn")], vec![key(egui::Key::Enter)], vec![key(egui::Key::Enter)], vec![pointer(700.0, 400.0), wheel(300.0)], vec![text(" 1")], vec![], vec![text("zz")]] {
            show("find", &mut app, events);
            // The search waits for a pause in the typing.
            std::thread::sleep(std::time::Duration::from_millis(400));
            for _ in 0..12 {
                show("find", &mut app, Vec::new());
            }
        }
    });
    for view in [ActiveView::BetterPaseoTasks, ActiveView::NewWorkspace, ActiveView::Schedules, ActiveView::Settings] {
        alone(|| {
            let mut app = App::with_workspaces(40);
            app.state().open_view(view);
            let scene = format!("view.{view:?}");
            for i in 0..10 {
                show(&scene, &mut app, vec![pointer(500.0, 200.0 + 24.0 * i as f32), wheel(if i > 4 { -80.0 } else { 0.0 })]);
            }
        });
    }
    // Turning, near and far, flat, with one agent lit and chosen, and in the past.
    alone(|| {
        let mut app = App::with_graph(120);
        let click = |x: f32, y: f32| {
            let button = |pressed| egui::Event::PointerButton { pos: egui::pos2(x, y), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            [pointer(x, y), button(true), button(false)]
        };
        for (scene, first, frames) in [
            ("graph.turn", vec![], 40),
            ("graph.near", vec![pointer(760.0, 400.0), wheel(500.0)], 40),
            ("graph.flat", vec![key(egui::Key::Num2)], 80),
            ("graph.lit", vec![pointer(700.0, 330.0)], 40),
            ("graph.chosen", click(760.0, 400.0).to_vec(), 60),
            ("graph.past", vec![key(egui::Key::Num3), key(egui::Key::F), key(egui::Key::Space)], 160),
        ] {
            show(scene, &mut app, first);
            for _ in 1..frames {
                show(scene, &mut app, Vec::new());
            }
        }
    });
}

const MIXED: &str = "# One\n\nWith `code` at a start, a [link](https://example.com/a) and *more*:\n\n1. first `x`\n2. second\n   - nested **b**\n\n> quoted text\n> goes on\n\n```ts\nconst a = 1; // one\n\nfunction f(b: Cart) {\n  return `t ${b}`;\n}\n```\n\n`inline` first, then a long line that has to wrap somewhere because it does not fit on one row of the page at all, `even with code at the wrap` in it.\n\n| k | v |\n|---|--:|\n| `a` | 1 |\n\n";

fn file(path: &str) -> FileEntry {
    serde_json::from_value(json!({ "name": path.rsplit('/').next(), "path": path, "kind": "file", "size": 1200, "modifiedAt": STAMP })).expect("file")
}

fn add_workspaces(state: &mut AppState, n: usize) {
    for i in 0..n {
        let ws: WorkspaceDescriptor = serde_json::from_value(workspace(i, i)).expect("workspace");
        state.workspaces.insert(ws.id.clone(), ws);
        let snap: AgentSnapshot = serde_json::from_value(agent(i, i)).expect("agent");
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
}

fn populate_graph(state: &mut AppState, n: usize) {
    use crate::agent_graph::{HistoryRead, Speaker, Talk};

    for i in 0..n {
        let at = 1_796_100_000 + i as i64 * 60;
        let from = if i % 4 == 0 { Speaker::You } else { Speaker::Agent(format!("ag-{}", i / 3)) };
        let talks = if i % 2 == 0 { vec![Talk { from, at, text: "Look into it".into() }] } else { Vec::new() };
        let entries = 40 + (i * 7919 % 97) as u64 * (i * 31 % 89) as u64;
        let read = HistoryRead { entries, talks, growth: vec![(at, entries)], ..Default::default() };
        state.graph.learn(format!("ag-{i}"), Some(read));
    }
    state.open_view(ActiveView::AgentGraph);
}

#[cfg(test)]
mod script_tests {
    use super::*;

    #[test]
    fn warm_stage_schedules_wake_after_initial_steps() {
        let mut app = App::new();
        let mut script = Script {
            parts: vec![("warm".into(), 16.0)],
            part: 0,
            began: None,
            step: 0,
            counters: None,
            frames: Vec::new(),
            cpu_us: 0.0,
            allocs: 0,
            allocs_seen: Vec::new(),
            frame_at: None,
            gaps: Vec::new(),
            refresh_ms: 1000.0 / 60.0,
            slow_us: None,
            slow: Vec::new(),
            counts: std::collections::BTreeMap::new(),
            frame_ns: 0,
            report: Vec::new(),
            progress: false,
            heartbeat: None,
        };
        for _ in 0..=ACTS_AT + 3 {
            let mut input = egui::RawInput::default();
            let mut out = app.ctx.run_ui(input.clone(), |_| {
                script.drive(&app.ctx, &mut input, &mut app.state);
            });
            out.textures_delta.clear();
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(
                delay <= std::time::Duration::from_secs(17),
                "warm stage must schedule a finite wake-up instead of idling forever (step={}, delay={delay:?})",
                script.step,
            );
        }
    }

    #[test]
    fn heartbeat_reports_frame_count_and_elapsed_while_ui_thread_is_stalled() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&lines);
        let mut heartbeat = ProgressHeartbeat::spawn(7, Duration::from_millis(20), move |line| {
            sink.lock().expect("lines").push(line);
        })
        .expect("heartbeat thread spawns");
        heartbeat.on_part_start(0, "warm");
        heartbeat.on_frame();
        heartbeat.on_frame();
        heartbeat.on_frame();

        // Simulate a stalled UI thread that stops calling `on_frame`; the separate heartbeat thread
        // must still emit periodic lines showing the frozen frame count and elapsed time.
        let deadline = Instant::now() + Duration::from_secs(2);
        while lines.lock().expect("lines").len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        heartbeat.finish();

        let captured = lines.lock().expect("lines").clone();
        assert!(captured.len() >= 2, "expected >=2 heartbeat lines, got {captured:?}");
        for line in &captured {
            assert!(
                line.starts_with("hexu-ui-script: heartbeat 1/7 warm frames=3 total_frames=3 elapsed="),
                "unexpected heartbeat line: {line}",
            );
        }
    }
}
