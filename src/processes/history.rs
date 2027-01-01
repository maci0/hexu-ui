//! In-memory diagnostics for the computer running hexu-ui.

use super::{Owner, ProcessInfo, ProcessSnapshot, summary_utilization, summary_vram};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use crate::time::Instant;

pub const WINDOW_SEC: i64 = 900;
const CAPACITY: usize = 450;
const FRAME_BINS: usize = 512;
const FRAME_BASE: u32 = (1.0_f32 / 1024.0).to_bits();

/// Sixteen buckets per power of two in milliseconds. Each cell holds a count and
/// the largest observed value. A worker swaps both together while the UI records.
struct FrameTimes([AtomicU64; FRAME_BINS]);

impl Default for FrameTimes {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU64::new(0)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct FrameSummary {
    p50: f32,
    p95: f32,
    p99: f32,
    max: f32,
}

impl FrameTimes {
    #[inline]
    fn record(&self, seconds: f32) {
        let ms = seconds * 1000.0;
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        let bits = ms.abs().to_bits();
        let index = ((bits.saturating_sub(FRAME_BASE) >> 19) as usize).min(FRAME_BINS - 1);
        let _ = self.0[index].try_update(Relaxed, Relaxed, |cell| {
            let count = ((cell >> 32) as u32).saturating_add(1);
            Some((u64::from(count) << 32) | u64::from((cell as u32).max(bits)))
        });
    }

    fn take(&self) -> Option<FrameSummary> {
        let bins = self.0.each_ref().map(|bin| bin.swap(0, Relaxed));
        let total: u64 = bins.iter().map(|bin| bin >> 32).sum();
        if total == 0 {
            return None;
        }
        let ranks = [50, 95, 99, 100].map(|p| (total * p).div_ceil(100));
        let mut values = [0.0; 4];
        let mut seen = 0;
        let mut rank = 0;
        for bin in bins {
            seen += bin >> 32;
            while rank < ranks.len() && seen >= ranks[rank] {
                values[rank] = f32::from_bits(bin as u32);
                rank += 1;
            }
        }
        let [p50, p95, p99, max] = values;
        Some(FrameSummary { p50, p95, p99, max })
    }
}

#[derive(Clone, Copy)]
struct Id([u8; 36]);

impl Id {
    fn parse(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        let valid = match bytes.len() {
            36 => bytes.iter().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => *b == b'-',
                _ => b.is_ascii_hexdigit(),
            }),
            20 => bytes.starts_with(b"wks_") && bytes[4..].iter().all(u8::is_ascii_hexdigit),
            _ => false,
        };
        if !valid {
            return None;
        }
        let mut id = [0; 36];
        id[..bytes.len()].copy_from_slice(bytes);
        Some(Self(id))
    }

    fn as_str(&self) -> &str {
        let len = if self.0.starts_with(b"wks_") { 20 } else { 36 };
        std::str::from_utf8(&self.0[..len]).expect("validated ASCII ID")
    }
}

#[derive(Clone, Copy)]
struct Consumer {
    pid: u32,
    name: &'static str,
    agent: Option<Id>,
    workspace: Option<Id>,
}

impl Consumer {
    fn process(p: &ProcessInfo) -> Self {
        let (agent, workspace) = match &p.owner {
            Owner::Agent { id, workspace, .. } => (Id::parse(id), workspace.as_deref()),
            Owner::Script { workspace, .. } | Owner::Terminal { workspace } => {
                (None, workspace.as_deref())
            }
            Owner::Hexu => (None, None),
        };
        // Process names can come from caller-controlled argv[0]. Retain only fixed labels.
        const PROGRAMS: &[&str] = &[
            "bash",
            "bun",
            "cargo",
            "claude",
            "codex",
            "curl",
            "docker",
            "fish",
            "gemini",
            "git",
            "go",
            "java",
            "make",
            "node",
            "npm",
            "opencode",
            "paseo",
            "paseo-daemon",
            "pnpm",
            "porffor",
            "python",
            "python3",
            "rustc",
            "sh",
            "sortie",
            "ssh",
            "hexu-ui",
            "uv",
            "zsh",
        ];
        let name = p.name.strip_suffix(".exe").unwrap_or(&p.name);
        let name = PROGRAMS
            .iter()
            .copied()
            .find(|label| name == *label)
            .unwrap_or("process");
        Self {
            pid: p.pid,
            name,
            agent,
            workspace: workspace.and_then(Id::parse),
        }
    }

    fn json<T: Serialize>(&self, value: T) -> Value {
        json!({
            "pid": self.pid,
            "name": self.name,
            "agentId": self.agent.as_ref().map(Id::as_str),
            "workspaceId": self.workspace.as_ref().map(Id::as_str),
            "value": value,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Metric<T> {
    value: Option<T>,
    top: Option<(Consumer, T)>,
}

// Track each winner by reference and sanitize only the winners that enter the ring.
struct Usage<'a, T> {
    sum: T,
    top: Option<(&'a ProcessInfo, T)>,
}

impl<T: Copy + Default + PartialOrd> Usage<'_, T> {
    fn new() -> Self {
        Self {
            sum: T::default(),
            top: None,
        }
    }

    fn metric(&self, value: Option<T>) -> Metric<T> {
        Metric {
            value,
            top: value.and_then(|_| self.top.map(|(p, usage)| (Consumer::process(p), usage))),
        }
    }
}

impl<'a, T: Copy + Default + PartialOrd> Usage<'a, T> {
    fn track(&mut self, p: &'a ProcessInfo, value: T, add: impl FnOnce(T, T) -> T) {
        self.sum = add(self.sum, value);
        if value > T::default()
            && self
                .top
                .is_none_or(|(top, max)| value > max || value == max && p.pid < top.pid)
        {
            self.top = Some((p, value));
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    sampled_at: i64,
    cpu: Metric<f32>,
    memory: Metric<u64>,
    disk: Metric<u64>,
    gpu: Metric<f32>,
    vram: Metric<u64>,
    frame: Option<FrameSummary>,
}

impl Sample {
    fn from_snapshot(
        sampled_at: i64,
        warm: bool,
        snapshot: &ProcessSnapshot,
        frame: Option<FrameSummary>,
    ) -> Self {
        let mut cpu = Usage::new();
        let mut memory = Usage::new();
        let mut disk = Usage::new();
        let mut gpu = Usage::new();
        let mut vram = Usage::new();
        for p in &snapshot.processes {
            if p.cpu.is_finite() {
                cpu.track(p, p.cpu, |a, b| a + b);
            }
            memory.track(p, p.memory, u64::saturating_add);
            disk.track(
                p,
                p.disk.read.saturating_add(p.disk.written),
                u64::saturating_add,
            );
            if p.gpu.is_finite() {
                gpu.track(p, p.gpu, |a, b| a + b);
            }
            vram.track(p, p.vram, u64::saturating_add);
        }
        let tracked = !snapshot.processes.is_empty();
        Self {
            sampled_at,
            cpu: cpu.metric((tracked && warm && cpu.sum.is_finite()).then_some(cpu.sum)),
            memory: memory.metric(tracked.then_some(memory.sum)),
            disk: disk.metric(
                (tracked && warm && snapshot.has_disk_io == Some(true)).then_some(disk.sum),
            ),
            gpu: gpu.metric(
                summary_utilization(&snapshot.gpus)
                    .filter(|v| v.is_finite())
                    .or_else(|| (gpu.sum > 0.0 && gpu.sum.is_finite()).then_some(gpu.sum)),
            ),
            vram: vram.metric(
                summary_vram(&snapshot.gpus)
                    .map(|(used, _)| used)
                    .or_else(|| (vram.sum > 0).then_some(vram.sum)),
            ),
            frame,
        }
    }

    fn point(self) -> Point {
        Point {
            sampled_at: self.sampled_at,
            cpu_percent: self.cpu.value,
            memory_bytes: self.memory.value,
            disk_bytes_per_sec: self.disk.value,
            gpu_percent: self.gpu.value,
            vram_bytes: self.vram.value,
            frame_time_ms: self.frame,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Point {
    sampled_at: i64,
    cpu_percent: Option<f32>,
    memory_bytes: Option<u64>,
    disk_bytes_per_sec: Option<u64>,
    gpu_percent: Option<f32>,
    vram_bytes: Option<u64>,
    frame_time_ms: Option<FrameSummary>,
}

fn push(samples: &mut VecDeque<Sample>, sample: Sample) {
    if samples.len() == CAPACITY {
        samples.pop_front();
    }
    samples.push_back(sample);
}

type Peaks = (
    Peak<f32>,
    Peak<u64>,
    Peak<u64>,
    Peak<f32>,
    Peak<u64>,
    Peak<f32>,
);

struct Peak<T>(Option<(i64, T, Option<(Consumer, T)>)>);

impl<T> Default for Peak<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Copy + PartialOrd + Serialize> Peak<T> {
    fn track(&mut self, at: i64, metric: Metric<T>) {
        if let Some(value) = metric.value
            && self.0.is_none_or(|(_, max, _)| value > max)
        {
            self.0 = Some((at, value, metric.top));
        }
    }

    fn status(&self) -> &'static str {
        if self.0.is_some() {
            "available"
        } else {
            "unavailable"
        }
    }

    fn json(&self) -> Value {
        self.0.map_or(Value::Null, |(at, value, top)| {
            json!({
                "sampledAt": at,
                "value": value,
                "topConsumer": top.map(|(p, usage)| p.json(usage)),
            })
        })
    }
}

pub struct History {
    frames: FrameTimes,
    samples: Mutex<VecDeque<Sample>>,
    hexu_ui: Consumer,
}

impl Default for History {
    fn default() -> Self {
        Self {
            frames: FrameTimes::default(),
            samples: Mutex::new(VecDeque::with_capacity(CAPACITY)),
            hexu_ui: Consumer {
                pid: std::process::id(),
                name: "hexu-ui",
                agent: None,
                workspace: None,
            },
        }
    }
}

impl History {
    #[inline]
    pub fn record_frame(&self, seconds: f32) {
        self.frames.record(seconds);
    }

    pub(super) fn sample(
        &self,
        now: Instant,
        last: &mut Option<Instant>,
        warm: bool,
        snapshot: &ProcessSnapshot,
    ) {
        if last.is_some_and(|at| now.duration_since(at) < super::INTERVAL) {
            return;
        }
        *last = Some(now);
        let at = jiff::Timestamp::now().as_second();
        let sample = Sample::from_snapshot(at, warm, snapshot, self.frames.take());
        push(
            &mut self
                .samples
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            sample,
        );
    }

    pub fn report(
        history: Option<&Self>,
        now: i64,
        window: i64,
        since: Option<i64>,
        limit: usize,
    ) -> Value {
        let start = since.unwrap_or(0).max(now.saturating_sub(window));
        let (mut cpu, mut memory, mut disk, mut gpu, mut vram, mut frame) = Peaks::default();
        let mut points = Vec::new();
        let mut count = 0;
        let mut data_at = None;
        if let Some(history) = history {
            let samples = history
                .samples
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let in_window = || {
                samples
                    .iter()
                    .filter(|s| (start..=now).contains(&s.sampled_at))
            };
            count = in_window().count();
            let displayed = limit.min(count);
            points.reserve_exact(displayed);
            for (i, s) in in_window().enumerate() {
                let at = s.sampled_at;
                data_at = Some(at);
                cpu.track(at, s.cpu);
                memory.track(at, s.memory);
                disk.track(at, s.disk);
                gpu.track(at, s.gpu);
                vram.track(at, s.vram);
                if let Some(stats) = s.frame {
                    frame.track(
                        at,
                        Metric {
                            value: Some(stats.max),
                            top: Some((history.hexu_ui, stats.max)),
                        },
                    );
                }
                // Spread points over the whole window, including the most recent point at limit 1.
                let next = if displayed <= 1 {
                    count - 1
                } else {
                    points.len() * (count - 1) / (displayed - 1)
                };
                if points.len() < displayed && i == next {
                    points.push(s.point());
                }
            }
        }

        json!({
            "scope": "hexu_ui_host",
            "sampledAt": data_at,
            "windowSec": window,
            "sampleCount": count,
            "availability": {
                "cpu": cpu.status(), "memory": memory.status(), "disk": disk.status(),
                "gpu": gpu.status(), "vram": vram.status(), "frameTime": frame.status(),
            },
            "peaks": {
                "cpu": cpu.json(), "memory": memory.json(), "disk": disk.json(),
                "gpu": gpu.json(), "vram": vram.json(), "frameTime": frame.json(),
            },
            "series": points,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processes::{DiskUse, NetUse};

    const AGENT: &str = "c3b49696-7d6b-43e6-98d2-7a37021f9147";
    const WORKSPACE: &str = "wks_3f47e254454f9246";

    fn process(pid: u32, value: u32) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: "node".into(),
            args: "--token secret-token --prompt private-prompt".into(),
            owner: Owner::Agent {
                id: AGENT.into(),
                workspace: Some(WORKSPACE.into()),
                cwd: Some("/private/project".into()),
            },
            live_cwd: Some("/private/project".into()),
            parent: 1,
            started: 1,
            started_at: 1,
            cpu: value as f32,
            memory: u64::from(value),
            disk: DiskUse {
                read: u64::from(value),
                written: 1,
            },
            net: NetUse::default(),
            gpu: value as f32,
            vram: u64::from(value),
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 1,
            open_fds: 1,
        }
    }

    #[test]
    fn ring_evicts_old_samples_and_obeys_the_time_window() {
        let history = History::default();
        {
            let mut samples = history.samples.lock().unwrap();
            for t in 0..CAPACITY + 5 {
                push(
                    &mut samples,
                    Sample {
                        sampled_at: t as i64 * 2,
                        ..Sample::default()
                    },
                );
            }
            assert_eq!(samples.len(), CAPACITY);
            assert_eq!(samples.front().unwrap().sampled_at, 10);
        }
        let now = (CAPACITY as i64 + 4) * 2;
        let data = History::report(Some(&history), now, WINDOW_SEC, None, 50);
        assert_eq!(data["sampleCount"], CAPACITY);
        assert_eq!(data["series"].as_array().unwrap().len(), 50);
        assert_eq!(data["series"][0]["sampledAt"], 10);
        assert_eq!(data["series"][49]["sampledAt"], now);

        let filtered = History::report(Some(&history), now, 12, Some(now - 4), 1);
        assert_eq!(filtered["sampleCount"], 3);
        assert_eq!(filtered["series"][0]["sampledAt"], now);
        let expired = History::report(Some(&history), now + WINDOW_SEC + 1, WINDOW_SEC, None, 50);
        assert_eq!(expired["sampleCount"], 0);
        assert!(expired["sampledAt"].is_null());
    }

    #[test]
    fn peaks_keep_the_winner_from_the_peak_sample_even_if_the_series_omits_it() {
        let history = History::default();
        let frame = FrameSummary {
            p50: 0.5,
            p95: 1.0,
            p99: 2.0,
            max: 9.0,
        };
        let mut snapshot = ProcessSnapshot {
            processes: vec![process(3, 20), process(2, 10)],
            cores: 4,
            total_memory: 100,
            has_disk_io: Some(true),
            ..ProcessSnapshot::default()
        };
        snapshot.processes[1].memory = 90;
        let hot = Sample::from_snapshot(102, true, &snapshot, Some(frame));
        {
            let mut samples = history.samples.lock().unwrap();
            push(
                &mut samples,
                Sample {
                    sampled_at: 100,
                    ..Sample::default()
                },
            );
            push(&mut samples, hot);
            push(
                &mut samples,
                Sample {
                    sampled_at: 104,
                    ..Sample::default()
                },
            );
        }
        let data = History::report(Some(&history), 104, WINDOW_SEC, None, 2);
        assert_eq!(data["series"][0]["sampledAt"], 100);
        assert_eq!(data["series"][1]["sampledAt"], 104);
        assert_eq!(data["sampleCount"], 3);
        for metric in ["cpu", "memory", "disk", "gpu", "vram"] {
            let peak = &data["peaks"][metric];
            assert_eq!(peak["sampledAt"], 102);
            assert_eq!(
                peak["topConsumer"]["pid"],
                if metric == "memory" { 2 } else { 3 }
            );
            assert_eq!(peak["topConsumer"]["name"], "node");
            assert_eq!(peak["topConsumer"]["agentId"], AGENT);
            assert_eq!(peak["topConsumer"]["workspaceId"], WORKSPACE);
        }
        assert_eq!(data["peaks"]["cpu"]["value"], 30.0);
        assert_eq!(data["peaks"]["memory"]["topConsumer"]["value"], 90);
        assert_eq!(data["peaks"]["disk"]["value"], 32);
        assert_eq!(data["peaks"]["frameTime"]["value"], 9.0);
        assert_eq!(
            data["peaks"]["frameTime"]["topConsumer"]["pid"],
            std::process::id()
        );
        assert_eq!(data["peaks"]["frameTime"]["topConsumer"]["name"], "hexu-ui");

        let serialized = data.to_string();
        for secret in ["secret-token", "private-prompt", "/private/project"] {
            assert!(!serialized.contains(secret));
        }
    }

    #[test]
    fn missing_measurements_are_null_and_measured_idle_cpu_is_zero() {
        let history = History::default();
        let idle = ProcessSnapshot {
            processes: vec![process(1, 0)],
            cores: 4,
            total_memory: 100,
            ..ProcessSnapshot::default()
        };
        {
            let mut samples = history.samples.lock().unwrap();
            push(
                &mut samples,
                Sample::from_snapshot(100, false, &ProcessSnapshot::default(), None),
            );
            push(&mut samples, Sample::from_snapshot(102, true, &idle, None));
        }
        let data = History::report(Some(&history), 102, WINDOW_SEC, None, 20);
        for field in [
            "cpuPercent",
            "memoryBytes",
            "diskBytesPerSec",
            "gpuPercent",
            "vramBytes",
            "frameTimeMs",
        ] {
            assert!(data["series"][0][field].is_null());
        }
        for metric in ["disk", "gpu", "vram", "frameTime"] {
            assert_eq!(data["availability"][metric], "unavailable");
            assert!(data["peaks"][metric].is_null());
        }
        assert_eq!(data["availability"]["cpu"], "available");
        assert_eq!(data["series"][1]["cpuPercent"], 0.0);
        assert!(data["peaks"]["cpu"]["topConsumer"].is_null());
    }

    #[test]
    fn arbitrary_argv_zero_and_owner_strings_are_omitted() {
        let mut p = process(1, 10);
        p.name = "secret-in-argv-zero".into();
        p.owner = Owner::Script {
            workspace: Some("secret-workspace".into()),
            name: "private-script".into(),
        };
        let data = Consumer::process(&p).json(10);
        assert_eq!(
            data,
            json!({"pid":1,"name":"process","agentId":null,"workspaceId":null,"value":10})
        );
    }

    #[test]
    fn frame_times_drain_once_and_keep_the_maximum() {
        let frames = FrameTimes::default();
        for seconds in [0.0005, 0.001, 0.001, 0.08, f32::NAN, -1.0] {
            frames.record(seconds);
        }
        assert_eq!(
            frames.take(),
            Some(FrameSummary {
                p50: 1.0,
                p95: 80.0,
                p99: 80.0,
                max: 80.0
            })
        );
        assert_eq!(frames.take(), None);
    }

    #[test]
    fn sampling_is_throttled_and_uses_fixed_storage() {
        assert!(
            CAPACITY * std::mem::size_of::<Sample>() + std::mem::size_of::<History>() < 512 * 1024
        );
        let history = History::default();
        let at = Instant::now();
        let mut last = None;
        let snapshot = ProcessSnapshot {
            processes: vec![process(1, 10)],
            cores: 4,
            ..Default::default()
        };

        #[cfg(not(feature = "bench"))]
        allocations::start();
        let capacity = history.samples.lock().unwrap().capacity();
        for i in 0..CAPACITY as u32 + 5 {
            let turn = at + super::super::INTERVAL * i;
            history.record_frame(0.001);
            history.sample(turn, &mut last, true, &snapshot);
            history.sample(turn, &mut last, true, &snapshot);
        }
        #[cfg(not(feature = "bench"))]
        assert_eq!(allocations::finish(), 0);
        let samples = history.samples.lock().unwrap();
        assert_eq!(samples.capacity(), capacity);
        assert_eq!(samples.back().unwrap().frame.unwrap().max, 1.0);
        assert!(
            samples.iter().all(|s| s.frame.is_some()),
            "a redundant sample drained the frame summary"
        );
    }

    #[cfg(not(feature = "bench"))]
    mod allocations {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        thread_local! { static COUNT: Cell<Option<usize>> = const { Cell::new(None) }; }

        struct Counting;

        #[global_allocator]
        static ALLOCATOR: Counting = Counting;

        fn count() {
            let _ = COUNT.try_with(|n| {
                if let Some(count) = n.get() {
                    n.set(Some(count + 1));
                }
            });
        }

        // SAFETY: allocation and deallocation delegate to System with the original arguments.
        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                count();
                unsafe { System.alloc(layout) }
            }

            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                unsafe { System.dealloc(ptr, layout) }
            }
        }

        pub fn start() {
            COUNT.set(Some(0));
        }

        pub fn finish() -> usize {
            COUNT.replace(None).unwrap()
        }
    }
}
