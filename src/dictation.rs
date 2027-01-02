//! Native microphone capture, real-time spectral analysis, and streaming dictation controller
//! backed by the server's `dictation_stream_*` WebSocket protocol.

pub mod context_bias;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod tiny;

use crate::client::UiCommand;
use crate::protocol::DICTATION_AUDIO_FORMAT;
use base64::Engine as _;
use crossbeam_channel::{Receiver, bounded};
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::process::Child;
#[cfg(not(any(target_os = "macos", windows)))]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use crate::time::{Duration, Instant};

pub(crate) const CAPTURE_AVAILABLE: bool =
    !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios"));

/// PCM capture sample rate required by hexu dictation.
pub const SAMPLE_RATE: f32 = 16_000.0;
/// Samples per 40 ms analysis frame (16 kHz * 0.04 s).
const FRAME_SAMPLES: usize = 640;
/// Bytes per 40 ms frame (s16le mono).
const FRAME_BYTES: usize = FRAME_SAMPLES * 2;
/// Frames batched into one daemon WebSocket chunk (80 ms), which live text waits for.
const FRAMES_PER_CHUNK: usize = 2;
/// Number of spectral visualizer bands.
pub const BAND_COUNT: usize = 24;
/// Pre-roll frames buffered before speech onset (~400 ms) so initial syllables are preserved.
const PRE_ROLL_FRAMES: usize = 10;
/// Minimum consecutive speech frames (~160 ms) to treat an utterance as real speech.
const MIN_SPEECH_FRAMES: usize = 4;
/// Silence duration after speech before hands-free dictation auto-commits.
const HANDS_FREE_SILENCE_SECS: f32 = 10.0;
/// Maximum single utterance duration before automatic finalization.
const MAX_UTTERANCE_SECS: usize = 30 * 60;
const FRAMES_PER_SECOND: usize = SAMPLE_RATE as usize / FRAME_SAMPLES;
const MAX_UTTERANCE_FRAMES: usize = MAX_UTTERANCE_SECS * FRAMES_PER_SECOND;
// Allow about ten seconds of audio for the daemon to acknowledge start.
const MAX_UNACKED_CHUNKS: usize = 128;
const LIMIT_WARNING_SECS: usize = 60;
const FINALIZE_GRACE: Duration = Duration::from_secs(3);
// The daemon can extend its idle watchdog as segments complete.
const DAEMON_FINALIZE_CEILING: Duration = Duration::from_secs(30 * 60);
/// Fallback timeout if the daemon does not finalize a finished stream.
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(15);
/// Safety timeout if `Transcribing` ever loses its stream without transitioning phase.
const ORPHAN_TRANSCRIBING_TIMEOUT: Duration = Duration::from_secs(3);

static NEXT_DICTATION_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_MUTE_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Low-level platform audio mute operations used by [`MuteStateMachine`].
pub trait SystemAudioMuteBackend: Send + 'static {
    fn is_muted(&mut self) -> Result<bool, String>;
    fn set_muted(&mut self, muted: bool) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveMute {
    token: u64,
    did_mute: bool,
}

/// Deterministic state machine ensuring we only mute unmuted speakers and always restore
/// the exact previous state without unmuting speakers that were already muted.
pub struct MuteStateMachine<B: SystemAudioMuteBackend> {
    backend: B,
    active: Option<ActiveMute>,
}

impl<B: SystemAudioMuteBackend> MuteStateMachine<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            active: None,
        }
    }

    pub fn acquire(&mut self, token: u64) {
        if let Some(active) = self.active.as_mut() {
            active.token = token;
            return;
        }
        match self.backend.is_muted() {
            Ok(true) => {
                // Already muted before dictation started: do not mute again and never unmute later.
                self.active = Some(ActiveMute {
                    token,
                    did_mute: false,
                });
            }
            Ok(false) => match self.backend.set_muted(true) {
                Ok(()) => {
                    self.active = Some(ActiveMute {
                        token,
                        did_mute: true,
                    });
                }
                Err(err) => {
                    log::warn!("failed to mute system audio output for dictation: {err}");
                }
            },
            Err(err) => {
                log::warn!("failed to query system audio mute state for dictation: {err}");
            }
        }
    }

    pub fn release(&mut self, token: u64) {
        if self.active.as_ref().is_some_and(|active| active.token == token) {
            let active = self.active.take().expect("checked above");
            if active.did_mute
                && let Err(err) = self.backend.set_muted(false)
            {
                log::warn!("failed to restore system audio output mute state: {err}");
            }
        }
    }
}

/// Asynchronous or mockable driver invoked by [`OutputMuteGuard`].
pub trait OutputMuteDriver: Send + Sync {
    fn acquire(&self, token: u64);
    fn release(&self, token: u64);
}

/// RAII guard that mutes system output while alive and always restores the previous state on drop.
pub struct OutputMuteGuard {
    token: u64,
    driver: Arc<dyn OutputMuteDriver>,
    released: bool,
}

impl OutputMuteGuard {
    pub fn acquire(driver: Arc<dyn OutputMuteDriver>) -> Self {
        let token = NEXT_MUTE_TOKEN.fetch_add(1, Ordering::Relaxed);
        driver.acquire(token);
        Self {
            token,
            driver,
            released: false,
        }
    }
}

impl Drop for OutputMuteGuard {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.driver.release(self.token);
        }
    }
}

enum MuteWorkerCmd {
    Acquire(u64),
    Release(u64),
    Flush(crossbeam_channel::Sender<()>),
}

static MUTE_WORKER: std::sync::OnceLock<Option<crossbeam_channel::Sender<MuteWorkerCmd>>> =
    std::sync::OnceLock::new();

fn mute_worker() -> Option<&'static crossbeam_channel::Sender<MuteWorkerCmd>> {
    if cfg!(test) {
        return None;
    }
    MUTE_WORKER
        .get_or_init(|| {
            let (tx, rx) = crossbeam_channel::unbounded::<MuteWorkerCmd>();
            let spawned = std::thread::Builder::new()
                .name("hexu-ui-audio-mute".into())
                .spawn(move || {
                    let mut machine = MuteStateMachine::new(OsAudioMuteBackend::default());
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            MuteWorkerCmd::Acquire(token) => machine.acquire(token),
                            MuteWorkerCmd::Release(token) => machine.release(token),
                            MuteWorkerCmd::Flush(ack) => {
                                let _ = ack.send(());
                            }
                        }
                    }
                });
            match spawned {
                Ok(_) => Some(tx),
                Err(err) => {
                    log::warn!("failed to start audio mute worker thread: {err}");
                    None
                }
            }
        })
        .as_ref()
}

/// Waits briefly for any queued output-mute restore command to finish before app exit.
pub fn flush_output_mute() {
    if cfg!(test) {
        return;
    }
    let Some(Some(tx)) = MUTE_WORKER.get() else {
        return;
    };
    let (ack_tx, ack_rx) = bounded(1);
    if tx.send(MuteWorkerCmd::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(std::time::Duration::from_millis(500));
    }
}

struct OsOutputMuteDriver;

impl OutputMuteDriver for OsOutputMuteDriver {
    fn acquire(&self, token: u64) {
        if cfg!(test) {
            return;
        }
        if let Some(tx) = mute_worker() {
            let _ = tx.send(MuteWorkerCmd::Acquire(token));
        }
    }

    fn release(&self, token: u64) {
        if cfg!(test) {
            return;
        }
        if let Some(tx) = mute_worker() {
            let _ = tx.send(MuteWorkerCmd::Release(token));
        }
    }
}

fn default_output_mute_driver() -> Arc<dyn OutputMuteDriver> {
    Arc::new(OsOutputMuteDriver)
}

#[cfg_attr(all(not(test), not(target_os = "linux")), expect(dead_code, reason = "used by Linux mute backend and tests"))]
pub(crate) fn parse_wpctl_muted(stdout: &str) -> Option<bool> {
    stdout.contains("Volume:").then(|| stdout.contains("[MUTED]"))
}

#[cfg_attr(all(not(test), not(target_os = "linux")), expect(dead_code, reason = "used by Linux mute backend and tests"))]
pub(crate) fn parse_pactl_muted(stdout: &str) -> Option<bool> {
    let lower = stdout.to_ascii_lowercase();
    let value = lower.split_once("mute:").map_or(lower.as_str(), |(_, rhs)| rhs).trim();
    match value {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

#[cfg_attr(all(not(test), not(target_os = "macos")), expect(dead_code, reason = "used by macOS mute backend and tests"))]
pub(crate) fn parse_macos_muted(stdout: &str) -> Option<bool> {
    match stdout.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxMuteTool {
    Wpctl,
    Pactl,
}

#[derive(Default)]
struct OsAudioMuteBackend {
    #[cfg(target_os = "linux")]
    tool: Option<LinuxMuteTool>,
}

#[cfg(target_os = "linux")]
impl SystemAudioMuteBackend for OsAudioMuteBackend {
    fn is_muted(&mut self) -> Result<bool, String> {
        if cfg!(test) {
            return Err("disabled in tests".into());
        }
        let try_wpctl = || -> Result<bool, String> {
            let output = crate::host::command("wpctl", &[("LC_ALL", "C")])
                .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|err| format!("wpctl: {err}"))?;
            if !output.status.success() {
                return Err(format!("wpctl exited with {}", output.status));
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            parse_wpctl_muted(&stdout).ok_or_else(|| format!("unexpected wpctl output: {}", stdout.trim()))
        };
        let try_pactl = || -> Result<bool, String> {
            let output = crate::host::command("pactl", &[("LC_ALL", "C")])
                .args(["get-sink-mute", "@DEFAULT_SINK@"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .map_err(|err| format!("pactl: {err}"))?;
            if !output.status.success() {
                return Err(format!("pactl exited with {}", output.status));
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            parse_pactl_muted(&stdout).ok_or_else(|| format!("unexpected pactl output: {}", stdout.trim()))
        };
        match self.tool {
            Some(LinuxMuteTool::Wpctl) => try_wpctl(),
            Some(LinuxMuteTool::Pactl) => try_pactl(),
            None => match try_wpctl() {
                Ok(muted) => {
                    self.tool = Some(LinuxMuteTool::Wpctl);
                    Ok(muted)
                }
                Err(wpctl_err) => match try_pactl() {
                    Ok(muted) => {
                        self.tool = Some(LinuxMuteTool::Pactl);
                        Ok(muted)
                    }
                    Err(pactl_err) => Err(format!("{wpctl_err}; {pactl_err}")),
                },
            },
        }
    }

    fn set_muted(&mut self, muted: bool) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        let arg = if muted { "1" } else { "0" };
        let run_wpctl = || -> Result<(), String> {
            let status = crate::host::command("wpctl", &[("LC_ALL", "C")])
                .args(["set-mute", "@DEFAULT_AUDIO_SINK@", arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|err| format!("wpctl: {err}"))?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("wpctl set-mute exited with {status}"))
            }
        };
        let run_pactl = || -> Result<(), String> {
            let status = crate::host::command("pactl", &[("LC_ALL", "C")])
                .args(["set-sink-mute", "@DEFAULT_SINK@", arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|err| format!("pactl: {err}"))?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("pactl set-sink-mute exited with {status}"))
            }
        };
        match self.tool {
            Some(LinuxMuteTool::Wpctl) => run_wpctl(),
            Some(LinuxMuteTool::Pactl) => run_pactl(),
            None => run_wpctl().or_else(|_| run_pactl()),
        }
    }
}

#[cfg(target_os = "macos")]
impl SystemAudioMuteBackend for OsAudioMuteBackend {
    fn is_muted(&mut self) -> Result<bool, String> {
        if cfg!(test) {
            return Err("disabled in tests".into());
        }
        let output = std::process::Command::new("osascript")
            .args(["-e", "output muted of (get volume settings)"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|err| format!("osascript: {err}"))?;
        if !output.status.success() {
            return Err(format!("osascript exited with {}", output.status));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        parse_macos_muted(&stdout)
            .ok_or_else(|| format!("unexpected osascript mute output: {}", stdout.trim()))
    }

    fn set_muted(&mut self, muted: bool) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        let script = if muted {
            "set volume with output muted"
        } else {
            "set volume without output muted"
        };
        let status = std::process::Command::new("osascript")
            .args(["-e", script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|err| format!("osascript: {err}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("osascript set volume exited with {status}"))
        }
    }
}

#[cfg(target_os = "windows")]
mod win_mute_ffi {
    unsafe extern "C" {
        pub fn hexu_ui_windows_get_output_muted() -> i32;
        pub fn hexu_ui_windows_set_output_muted(muted: i32) -> i32;
    }
}

#[cfg(target_os = "windows")]
impl SystemAudioMuteBackend for OsAudioMuteBackend {
    fn is_muted(&mut self) -> Result<bool, String> {
        if cfg!(test) {
            return Err("disabled in tests".into());
        }
        // SAFETY: self-contained COM helper that queries default audio render endpoint mute state.
        match unsafe { win_mute_ffi::hexu_ui_windows_get_output_muted() } {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("Windows CoreAudio GetMute failed".into()),
        }
    }

    fn set_muted(&mut self, muted: bool) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        // SAFETY: self-contained COM helper that sets default audio render endpoint mute state.
        if unsafe { win_mute_ffi::hexu_ui_windows_set_output_muted(i32::from(muted)) } == 0 {
            Ok(())
        } else {
            Err("Windows CoreAudio SetMute failed".into())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
impl SystemAudioMuteBackend for OsAudioMuteBackend {
    fn is_muted(&mut self) -> Result<bool, String> {
        Err("system audio mute unsupported on this platform".into())
    }

    fn set_muted(&mut self, _muted: bool) -> Result<(), String> {
        Ok(())
    }
}

fn next_dictation_id() -> String {
    let n = NEXT_DICTATION_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = jiff::Timestamp::now().as_millisecond().unsigned_abs();
    format!("hexu-ui-vibe-{ts}-{n}")
}

/// Center frequencies (Hz) for the 24-band vocal harmonic analyzer (90 Hz .. 5.4 kHz).
const BAND_FREQS_HZ: [f32; BAND_COUNT] = [
    95.0, 125.0, 160.0, 200.0, 250.0, 310.0, 385.0, 470.0, 575.0, 700.0, 850.0, 1030.0, 1250.0,
    1510.0, 1820.0, 2180.0, 2600.0, 3080.0, 3620.0, 4200.0, 4750.0, 5150.0, 5500.0, 5900.0,
];

/// One 40 ms slice of captured audio plus its real-time spectral metrics.
#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub pcm: Vec<u8>,
    /// Perceptually scaled RMS energy in `0.0..=1.0`.
    pub rms: f32,
    /// Normalized Goertzel sub-band energies in `0.0..=1.0`.
    pub bands: [f32; BAND_COUNT],
}

#[derive(Clone, Debug)]
enum MicEvent {
    BackendReady(String),
    Frame(AudioFrame),
    Unavailable(String),
}

#[cfg(not(any(target_os = "macos", windows)))]
struct BackendSpec {
    label: &'static str,
    program: &'static str,
    args: &'static [&'static str],
}

#[cfg(not(any(target_os = "macos", windows)))]
fn candidate_backends() -> &'static [BackendSpec] {
    #[cfg(target_os = "linux")]
    {
        &[
            BackendSpec {
                label: "PipeWire",
                program: "pw-record",
                args: &["--raw", "--format=s16", "--rate=16000", "--channels=1", "-"],
            },
            BackendSpec {
                label: "PulseAudio",
                program: "parec",
                args: &[
                    "--raw",
                    "--format=s16le",
                    "--rate=16000",
                    "--channels=1",
                    "--latency-msec=40",
                ],
            },
            BackendSpec {
                label: "ALSA",
                program: "arecord",
                args: &["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"],
            },
            BackendSpec {
                label: "FFmpeg",
                program: "ffmpeg",
                args: &[
                    "-loglevel",
                    "quiet",
                    "-f",
                    "pulse",
                    "-i",
                    "default",
                    "-ac",
                    "1",
                    "-ar",
                    "16000",
                    "-f",
                    "s16le",
                    "pipe:1",
                ],
            },
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        &[]
    }
}

pub type InputDevices = Vec<String>;

pub fn input_devices(ctx: egui::Context) -> Arc<std::sync::OnceLock<InputDevices>> {
    let devices = Arc::new(std::sync::OnceLock::new());
    let result = devices.clone();
    #[cfg(not(target_arch = "wasm32"))]
    if !cfg!(test) {
        let worker = std::thread::Builder::new().name("mic-devices".into()).spawn(move || {
            #[cfg(target_os = "linux")]
            let inputs = Command::new("pactl")
                .args(["list", "short", "sources"])
                .env("LC_ALL", "C")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| parse_input_devices(&String::from_utf8_lossy(&output.stdout)))
                .unwrap_or_default();
            #[cfg(not(target_os = "linux"))]
            let inputs = Vec::new();
            let _ = result.set(inputs);
            ctx.request_repaint();
        });
        if worker.is_ok() {
            return devices;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (ctx, result);
    let _ = devices.set(Vec::new());
    devices
}

#[cfg(target_os = "linux")]
fn parse_input_devices(listing: &str) -> InputDevices {
    let mut devices: Vec<_> = listing.lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .filter(|name| !name.ends_with(".monitor"))
        .map(str::to_owned)
        .collect();
    devices.sort_unstable();
    devices.dedup();
    devices
}

#[cfg(not(any(target_os = "macos", windows)))]
fn capture_device_arg(program: &str, selected: Option<&str>) -> Option<Option<String>> {
    match selected {
        None => Some(None),
        Some(name) if program == "parec" => Some(Some(format!("--device={name}"))),
        Some(_) => None,
    }
}

#[derive(Default)]
pub struct MicrophoneTest {
    level: std::sync::atomic::AtomicU32,
    result: std::sync::OnceLock<Result<f32, String>>,
}

impl MicrophoneTest {
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn result(&self) -> Option<&Result<f32, String>> {
        self.result.get()
    }
}

fn smooth_mic_level(previous: f32, input: f32) -> f32 {
    let rate: f32 = if input > previous { 30.0 } else { 8.0 };
    let frame_secs = FRAME_SAMPLES as f32 / SAMPLE_RATE;
    previous + (input - previous) * (1.0 - (-rate * frame_secs).exp())
}

/// Measures three seconds of local input without opening a dictation stream.
pub fn test_microphone(ctx: egui::Context, device: Option<String>) -> Arc<MicrophoneTest> {
    let test = Arc::new(MicrophoneTest::default());
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ctx, device);
        let _ = test.result.set(Err("Microphone capture is unavailable in the browser.".into()));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if cfg!(test) {
            let _ = test.result.set(Err("Microphone capture is disabled in tests.".into()));
            return test;
        }
        let reply = test.clone();
        let worker = std::thread::Builder::new().name("mic-check".into()).spawn(move || {
            let mic = MicCapture::start(None, device);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut peak: Option<f32> = None;
            let mut level = 0.0;
            let measured = loop {
                match mic.rx.recv_deadline(end) {
                    Ok(MicEvent::Frame(frame)) => {
                        peak = Some(peak.unwrap_or(0.0).max(frame.rms));
                        level = smooth_mic_level(level, frame.rms);
                        reply.level.store(level.to_bits(), Ordering::Relaxed);
                        ctx.request_repaint();
                    }
                    Ok(MicEvent::BackendReady(_)) => {}
                    Ok(MicEvent::Unavailable(reason)) => break Err(reason),
                    Err(_) => break peak.ok_or_else(|| "No audio received. Check the input device and permissions.".to_owned()),
                }
            };
            drop(mic);
            let _ = reply.result.set(measured);
            ctx.request_repaint();
        });
        if let Err(err) = worker {
            let _ = test.result.set(Err(err.to_string()));
        }
    }
    test
}

/// The thread that reads the microphone.
struct MicCapture {
    stop: Arc<AtomicBool>,
    /// The program that records, where the thread does not open the device itself.
    child: Arc<Mutex<Option<Child>>>,
    rx: Receiver<MicEvent>,
}

impl MicCapture {
    fn start(ctx: Option<egui::Context>, device: Option<String>) -> Self {
        #[cfg(test)]
        if ctx.is_some() {
            return tests::open_mic().0;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = bounded(64);

        let stop_bg = Arc::clone(&stop);
        let child_bg = Arc::clone(&child_slot);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-vibe-mic".into())
            .spawn(move || {
                run_capture_loop(stop_bg, child_bg, tx, ctx, device);
            });

        Self {
            stop,
            child: child_slot,
            rx,
        }
    }

    fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_capture_loop(
    stop: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    tx: crossbeam_channel::Sender<MicEvent>,
    ctx: Option<egui::Context>,
    device: Option<String>,
) {
    if let Err(reason) = capture(&stop, &child_slot, &tx, ctx.as_ref(), device.as_deref())
        && !stop.load(Ordering::Acquire)
    {
        let _ = tx.try_send(MicEvent::Unavailable(reason));
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }
}

/// Reads the microphone until `stop`. Fails when it gives no sound at all.
#[cfg(any(target_os = "macos", windows))]
fn capture(
    stop: &AtomicBool,
    _: &Mutex<Option<Child>>,
    tx: &crossbeam_channel::Sender<MicEvent>,
    ctx: Option<&egui::Context>,
    _: Option<&str>,
) -> Result<(), String> {
    let mut microphone = crate::sound_device::Microphone::open().map_err(|err| err.to_string())?;
    if send_frames(&mut microphone, "System", stop, tx, ctx) {
        Ok(())
    } else {
        Err("no sound came from it".into())
    }
}

/// Reads the microphone until `stop`. Fails when no program here gives any sound.
#[cfg(not(any(target_os = "macos", windows)))]
fn capture(
    stop: &AtomicBool,
    child_slot: &Mutex<Option<Child>>,
    tx: &crossbeam_channel::Sender<MicEvent>,
    ctx: Option<&egui::Context>,
    device: Option<&str>,
) -> Result<(), String> {
    let mut last_err = String::from("No supported microphone capture tool found");
    for spec in candidate_backends() {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(device_arg) = capture_device_arg(spec.program, device) else {
            continue;
        };
        let spawned = Command::new(spec.program)
            .args(spec.args)
            .args(device_arg)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(err) => {
                last_err = format!("{}: {err}", spec.program);
                continue;
            }
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            continue;
        };
        if let Ok(mut guard) = child_slot.lock() {
            *guard = Some(child);
        }

        let got_any_frame = send_frames(&mut stdout, spec.label, stop, tx, ctx);

        if let Ok(mut guard) = child_slot.lock()
            && let Some(mut c) = guard.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }

        if got_any_frame || stop.load(Ordering::Acquire) {
            return Ok(());
        }
        last_err = format!("{} exited without audio input", spec.label);
    }
    Err(match device {
        Some(device) => format!("Could not open {device}: {last_err}. Select System default to use the default input."),
        None => last_err,
    })
}

/// Sends what the microphone gives until `stop` or its end. Returns whether it gave anything.
fn send_frames(
    reader: &mut impl std::io::Read,
    label: &str,
    stop: &AtomicBool,
    tx: &crossbeam_channel::Sender<MicEvent>,
    ctx: Option<&egui::Context>,
) -> bool {
    let mut buf = vec![0u8; FRAME_BYTES];
    let mut got_any_frame = false;
    while !stop.load(Ordering::Acquire) {
        match read_exact_or_stop(reader, &mut buf, stop) {
            Ok(true) => {
                if !got_any_frame {
                    got_any_frame = true;
                    let _ = tx.try_send(MicEvent::BackendReady(label.to_owned()));
                }
                let _ = tx.try_send(MicEvent::Frame(analyze_pcm16_frame(&buf)));
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            }
            Ok(false) | Err(_) => break,
        }
    }
    got_any_frame
}

fn read_exact_or_stop(
    reader: &mut impl std::io::Read,
    buf: &mut [u8],
    stop: &AtomicBool,
) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        if stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            return Ok(false);
        }
        filled += n;
    }
    Ok(true)
}

/// Computes normalized RMS, peak, and 24-band Goertzel spectrum from one s16le mono frame.
pub fn analyze_pcm16_frame(pcm: &[u8]) -> AudioFrame {
    let sample_count = pcm.len() / 2;
    if sample_count == 0 {
        return AudioFrame {
            pcm: pcm.to_vec(),
            rms: 0.0,
            bands: [0.0; BAND_COUNT],
        };
    }

    let mut samples = [0.0f32; FRAME_SAMPLES];
    let n = sample_count.min(FRAME_SAMPLES);
    let mut sum_sq = 0.0f32;
    for (i, chunk) in pcm.chunks_exact(2).take(n).enumerate() {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
        // Hann-windowed sample stored for clean spectral bins
        let w = 0.5 * (1.0 - (TAU * i as f32 / (n as f32 - 1.0).max(1.0)).cos());
        samples[i] = s * w;
        sum_sq += s * s;
    }
    let raw_rms = (sum_sq / n as f32).sqrt();
    // Perceptual lift, so that soft speech moves the visualizer too
    let rms = (raw_rms * 5.2).powf(0.72).clamp(0.0, 1.0);

    let mut bands = [0.0f32; BAND_COUNT];
    let inv_n = 1.0 / (n as f32);
    for (b, &freq) in BAND_FREQS_HZ.iter().enumerate() {
        let omega = TAU * freq / SAMPLE_RATE;
        let coeff = 2.0 * omega.cos();
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        for &x in &samples[..n] {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
        let mag = (power.sqrt() * inv_n * 18.0).powf(0.68);
        // Gentle high-frequency tilt compensation for speech formants
        let tilt = 1.0 + (b as f32 / BAND_COUNT as f32) * 0.55;
        bands[b] = (mag * tilt).clamp(0.0, 1.0);
    }

    AudioFrame {
        pcm: pcm.to_vec(),
        rms,
        bands,
    }
}

/// What starts and ends a message in Vibe Mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListenMode {
    /// Mic stays armed; speech automatically opens dictation and a pause sends it.
    HandsFree,
    /// Space or a click starts, and the same ends and sends, as does letting go of a held Space.
    /// The microphone is closed in between.
    TapToTalk,
}

impl ListenMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::HandsFree => Self::TapToTalk,
            Self::TapToTalk => Self::HandsFree,
        }
    }
}

/// High-level state of the dictation pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationPhase {
    Muted,
    Listening,
    Recording,
    Transcribing,
    Error(String),
}

/// Side-effect returned by `DictationController` for `AppState` to execute.
#[derive(Clone, Debug)]
pub enum DictationAction {
    SendCommand(UiCommand),
    FinalTranscript(String),
    DraftTranscript(String),
    RecordingLimitReached,
}

struct ActiveStream {
    #[cfg(not(target_arch = "wasm32"))]
    local: Option<tiny::Stream>,
    id: String,
    acked: bool,
    next_seq: u32,
    finish_when_acked: bool,
    pending_pcm: Vec<u8>,
    queued_chunks: VecDeque<(u32, String)>,
    speech_frames: usize,
    silence_secs: f32,
    recorded_frames: usize,
    reached_limit: bool,
    manual: bool,
    finalizing_since: Option<Instant>,
    finalize_started_at: Option<Instant>,
    finalize_timeout: Duration,
}

impl ActiveStream {
    fn local(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        { self.local.is_some() }
        #[cfg(target_arch = "wasm32")]
        { false }
    }

    fn push_pcm(&mut self, pcm: Vec<u8>, actions: &mut Vec<DictationAction>) -> Result<(), String> {
        let seq = self.next_seq;
        self.next_seq += 1;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(local) = &self.local {
            return local.send(Some(pcm));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(pcm);
        if self.acked {
            actions.push(DictationAction::SendCommand(UiCommand::DictationStreamChunk {
                dictation_id: self.id.clone(),
                seq,
                audio_base64: encoded,
                format: DICTATION_AUDIO_FORMAT.to_owned(),
            }));
        } else {
            self.queued_chunks.push_back((seq, encoded));
        }
        Ok(())
    }
}

/// Manages microphone capture, voice activity detection and local or daemon recognition.
pub struct DictationController {
    pub tinyasr: bool,
    capture: Option<MicCapture>,
    input_device: Option<String>,
    pub listen_mode: ListenMode,
    /// How loud this app plays right now, from 0 to 1. Speech has to be louder.
    pub playback: f32,
    pub phase: DictationPhase,
    pub backend_name: Option<String>,
    pub partial_text: String,
    /// How many messages were begun, which tells one from the next.
    pub messages: u64,
    /// Smoothed overall vocal energy in `0.0..=1.0`.
    pub energy: f32,
    /// Smoothed 24-band spectrum for radial/ribbon visualizers.
    pub bands: [f32; BAND_COUNT],
    /// Keeps microphone capture warm between utterances (true in Vibe Mode, false for one-shot dictation).
    keep_mic_warm: bool,
    /// Adaptive ambient noise floor estimate (RMS).
    noise_floor: f32,
    /// Rolling pre-roll PCM frames so hands-free speech never loses its first syllables.
    pre_roll: VecDeque<Vec<u8>>,
    stream: Option<ActiveStream>,
    orphan_transcribing_since: Option<Instant>,
    last_poll: Option<Instant>,
    /// Whether to mute system audio output while actively recording dictation.
    mute_output_while_dictating: bool,
    output_mute_driver: Arc<dyn OutputMuteDriver>,
    output_mute_guard: Option<OutputMuteGuard>,
}

impl Default for DictationController {
    fn default() -> Self {
        Self::new()
    }
}

impl DictationController {
    pub fn new() -> Self {
        Self::with_mute_output(true)
    }

    pub fn with_mute_output(mute_output_while_dictating: bool) -> Self {
        Self {
            capture: None,
            input_device: None,
            listen_mode: ListenMode::TapToTalk,
            playback: 0.0,
            phase: DictationPhase::Muted,
            backend_name: None,
            partial_text: String::new(),
            messages: 0,
            energy: 0.0,
            bands: [0.0; BAND_COUNT],
            keep_mic_warm: false,
            noise_floor: 0.04,
            pre_roll: VecDeque::with_capacity(PRE_ROLL_FRAMES),
            stream: None,
            tinyasr: false,
            orphan_transcribing_since: None,
            last_poll: None,
            mute_output_while_dictating,
            output_mute_driver: default_output_mute_driver(),
            output_mute_guard: None,
        }
    }

    /// Updates whether system audio output is muted during recording. Turning it off while
    /// recording immediately releases the guard and restores audio output.
    pub fn set_mute_output_while_dictating(&mut self, enabled: bool) {
        self.mute_output_while_dictating = enabled;
        if !enabled {
            self.release_output_mute();
        } else if self.phase == DictationPhase::Recording {
            self.acquire_output_mute_if_enabled();
        }
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "used in tests"))]
    pub fn set_input_device(&mut self, device: Option<String>) {
        self.input_device = device;
    }

    pub fn mute_output_while_dictating(&self) -> bool {
        self.mute_output_while_dictating
    }

    fn acquire_output_mute_if_enabled(&mut self) {
        if self.mute_output_while_dictating && self.output_mute_guard.is_none() {
            self.output_mute_guard = Some(OutputMuteGuard::acquire(Arc::clone(
                &self.output_mute_driver,
            )));
        }
    }

    fn release_output_mute(&mut self) {
        self.output_mute_guard = None;
    }

    /// Whether the microphone or a dictation stream is currently active.
    pub fn is_active(&self) -> bool {
        self.capture.is_some()
            || self.stream.is_some()
            || matches!(
                self.phase,
                DictationPhase::Listening
                    | DictationPhase::Recording
                    | DictationPhase::Transcribing
            )
    }

    pub fn stream_id(&self) -> Option<&str> {
        self.stream.as_ref().map(|stream| stream.id.as_str())
    }

    pub fn is_recording(&self) -> bool {
        self.phase == DictationPhase::Recording
    }

    /// How long the user has been quiet in the current recording.
    pub fn silence_secs(&self) -> f32 {
        self.stream.as_ref().map_or(0.0, |stream| stream.silence_secs)
    }

    pub fn is_transcribing(&self) -> bool {
        self.phase == DictationPhase::Transcribing
    }

    pub fn recording_limit_warning(&self) -> Option<usize> {
        let stream = self.stream.as_ref().filter(|_| self.is_recording())?;
        let remaining = (MAX_UTTERANCE_FRAMES - stream.recorded_frames).div_ceil(FRAMES_PER_SECOND);
        (remaining <= LIMIT_WARNING_SECS).then_some(remaining)
    }

    pub fn reached_recording_limit(&self) -> bool {
        self.stream.as_ref().is_some_and(|stream| stream.reached_limit)
    }

    /// Starts continuous microphone capture (used by Vibe Mode).
    pub fn start_mic(&mut self, ctx: Option<egui::Context>) {
        self.keep_mic_warm = true;
        if self.capture.is_some() {
            if matches!(self.phase, DictationPhase::Muted | DictationPhase::Error(_)) {
                self.phase = DictationPhase::Listening;
            }
            return;
        }
        self.pre_roll.clear();
        self.partial_text.clear();
        self.phase = DictationPhase::Listening;
        self.last_poll = Some(Instant::now());
        self.capture = Some(MicCapture::start(ctx, self.input_device.clone()));
    }

    /// Starts one-shot manual dictation for regular composer input.
    /// Releases the microphone automatically once transcription finishes or cancels.
    pub fn start_one_shot(&mut self, ctx: Option<egui::Context>, connected: bool) -> Vec<DictationAction> {
        if !connected {
            return Vec::new();
        }
        let mut actions = if self.stream.is_some() {
            self.cancel_current()
        } else {
            Vec::new()
        };
        self.keep_mic_warm = false;
        self.pre_roll.clear();
        self.partial_text.clear();
        self.orphan_transcribing_since = None;
        self.last_poll = Some(Instant::now());
        if self.capture.is_none() {
            self.capture = Some(MicCapture::start(ctx, self.input_device.clone()));
        }
        actions.extend(self.begin_recording(true));
        actions
    }

    /// Stops microphone capture and cancels any active dictation stream.
    pub fn stop_all(&mut self) -> Vec<DictationAction> {
        self.keep_mic_warm = false;
        self.orphan_transcribing_since = None;
        self.release_output_mute();
        let mut actions = Vec::new();
        if let Some(stream) = self.stream.take().filter(|s| !s.local()) {
            actions.push(DictationAction::SendCommand(
                UiCommand::DictationStreamCancel {
                    dictation_id: stream.id,
                },
            ));
        }
        if let Some(cap) = self.capture.take() {
            cap.shutdown();
        }
        self.pre_roll.clear();
        self.partial_text.clear();
        self.energy = 0.0;
        self.bands = [0.0; BAND_COUNT];
        self.last_poll = None;
        self.phase = DictationPhase::Muted;
        actions
    }

    /// Aborts any in-flight dictation stream after a daemon disconnect, reconnect, or host switch.
    /// Preserves any partial transcript as a draft without sending cancel to the dead connection.
    pub fn on_disconnected(&mut self) -> Option<DictationAction> {
        self.orphan_transcribing_since = None;
        let had_stream = self.stream.take().is_some();
        let was_in_flight = matches!(
            self.phase,
            DictationPhase::Recording | DictationPhase::Transcribing
        );
        if !had_stream && !was_in_flight {
            return None;
        }
        let partial = std::mem::take(&mut self.partial_text).trim().to_owned();
        self.finish_session_state();
        (!partial.is_empty()).then_some(DictationAction::DraftTranscript(partial))
    }

    /// Remaining time until the active finalization safety timeout fires, if any.
    pub fn next_timeout_in(&self) -> Option<Duration> {
        if self.phase != DictationPhase::Transcribing {
            return None;
        }
        let now = Instant::now();
        if let Some(ref stream) = self.stream {
            if stream.local() {
                return Some(Duration::from_millis(40));
            }
            let idle_left = stream.finalizing_since.map_or(Duration::ZERO, |since| {
                stream
                    .finalize_timeout
                    .saturating_sub(now.saturating_duration_since(since))
            });
            let ceiling = DAEMON_FINALIZE_CEILING.saturating_add(FINALIZE_GRACE);
            let ceiling_left = stream.finalize_started_at.map_or(ceiling, |start| {
                ceiling.saturating_sub(now.saturating_duration_since(start))
            });
            Some(idle_left.min(ceiling_left))
        } else {
            let left = self.orphan_transcribing_since.map_or(ORPHAN_TRANSCRIBING_TIMEOUT, |since| {
                ORPHAN_TRANSCRIBING_TIMEOUT.saturating_sub(now.saturating_duration_since(since))
            });
            Some(left)
        }
    }

    /// Releases mic unless `keep_mic_warm`.
    fn finish_session_state(&mut self) {
        self.release_output_mute();
        if self.keep_mic_warm && self.capture.is_some() {
            self.phase = DictationPhase::Listening;
        } else {
            if let Some(cap) = self.capture.take() {
                cap.shutdown();
            }
            self.pre_roll.clear();
            self.energy = 0.0;
            self.bands = [0.0; BAND_COUNT];
            self.last_poll = None;
            self.phase = DictationPhase::Muted;
        }
    }

    /// Toggles the message or microphone according to mode.
    pub fn toggle_primary_action(&mut self, ctx: Option<egui::Context>, connected: bool) -> Vec<DictationAction> {
        match self.phase {
            DictationPhase::Recording => self.finish_recording(),
            DictationPhase::Transcribing => Vec::new(),
            DictationPhase::Muted | DictationPhase::Error(_) => {
                if self.listen_mode == ListenMode::TapToTalk {
                    self.start_one_shot(ctx, connected)
                } else {
                    self.start_mic(ctx);
                    Vec::new()
                }
            }
            DictationPhase::Listening => match self.listen_mode {
                ListenMode::TapToTalk => {
                    if connected {
                        self.begin_recording(true)
                    } else {
                        Vec::new()
                    }
                }
                ListenMode::HandsFree => {
                    // Space toggles mute while hands-free is armed.
                    self.mute()
                }
            },
        }
    }

    pub fn mute(&mut self) -> Vec<DictationAction> {
        self.release_output_mute();
        let mut actions = self.cancel_current();
        if let Some(cap) = self.capture.take() {
            cap.shutdown();
        }
        self.pre_roll.clear();
        self.phase = DictationPhase::Muted;
        actions.shrink_to_fit();
        actions
    }

    pub fn cancel_current(&mut self) -> Vec<DictationAction> {
        self.release_output_mute();
        self.orphan_transcribing_since = None;
        let mut actions = Vec::new();
        if let Some(stream) = self.stream.take().filter(|s| !s.local()) {
            actions.push(DictationAction::SendCommand(
                UiCommand::DictationStreamCancel {
                    dictation_id: stream.id,
                },
            ));
        }
        self.partial_text.clear();
        if !matches!(self.phase, DictationPhase::Error(_)) {
            self.finish_session_state();
        }
        actions
    }

    pub fn finish_recording(&mut self) -> Vec<DictationAction> {
        let mut actions = Vec::new();
        if self.phase != DictationPhase::Recording {
            return actions;
        }
        if self.stream.is_none() {
            self.partial_text.clear();
            self.finish_session_state();
            return actions;
        }
        // Recording has stopped; restore speaker output immediately while transcribing.
        self.release_output_mute();
        let Some(stream) = self.stream.as_mut() else {
            return actions;
        };
        // Flush remaining PCM as the final chunk before finishing.
        if !stream.pending_pcm.is_empty() {
            let chunk_bytes = std::mem::take(&mut stream.pending_pcm);
            if let Err(err) = stream.push_pcm(chunk_bytes, &mut actions) {
                let id = stream.id.clone();
                return self.on_error(&id, err, false).into_iter().collect();
            }
        }
        if stream.next_seq == 0 {
            return self.cancel_current();
        }

        if !self.keep_mic_warm && let Some(cap) = &self.capture {
            cap.stop.store(true, Ordering::Release);
        }
        let now = Instant::now();
        self.phase = DictationPhase::Transcribing;
        self.orphan_transcribing_since = None;
        stream.finalizing_since = Some(now);
        stream.finalize_started_at = Some(now);
        // Older daemons and cold starts can delay the finish acknowledgement.
        let recorded_secs = stream.recorded_frames.div_ceil(FRAMES_PER_SECOND) as u64;
        stream.finalize_timeout = (FINALIZE_TIMEOUT + Duration::from_secs(recorded_secs))
            .min(DAEMON_FINALIZE_CEILING);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(local) = &stream.local {
            if let Err(err) = local.send(None) {
                let id = stream.id.clone();
                actions.extend(self.on_error(&id, err, false));
            }
            return actions;
        }
        if stream.acked {
            let final_seq = stream.next_seq - 1;
            actions.push(DictationAction::SendCommand(
                UiCommand::DictationStreamFinish {
                    dictation_id: stream.id.clone(),
                    final_seq,
                },
            ));
        } else {
            stream.finish_when_acked = true;
        }
        actions
    }

    fn begin_recording(&mut self, manual: bool) -> Vec<DictationAction> {
        let id = next_dictation_id();
        let mut pending_pcm = Vec::with_capacity(FRAME_BYTES * (PRE_ROLL_FRAMES + 2));
        if !manual {
            for frame in self.pre_roll.drain(..) {
                pending_pcm.extend_from_slice(&frame);
            }
        } else {
            self.pre_roll.clear();
        }
        self.partial_text.clear();
        self.orphan_transcribing_since = None;
        self.messages += 1;
        self.phase = DictationPhase::Recording;
        self.acquire_output_mute_if_enabled();
        let recorded_frames = pending_pcm.len() / FRAME_BYTES;
        #[cfg(not(target_arch = "wasm32"))]
        let local = if self.tinyasr {
            match tiny::Stream::start() {
                Ok(worker) => Some(worker),
                Err(err) => {
                    self.stop_all();
                    self.phase = DictationPhase::Error(err);
                    return Vec::new();
                }
            }
        } else {
            None
        };
        self.stream = Some(ActiveStream {
            #[cfg(not(target_arch = "wasm32"))]
            local,
            id: id.clone(),
            acked: false,
            next_seq: 0,
            finish_when_acked: false,
            pending_pcm,
            queued_chunks: VecDeque::new(),
            speech_frames: usize::from(!manual),
            silence_secs: 0.0,
            recorded_frames,
            reached_limit: false,
            manual,
            finalizing_since: None,
            finalize_started_at: None,
            finalize_timeout: FINALIZE_TIMEOUT,
        });
        if self.stream.as_ref().is_some_and(ActiveStream::local) {
            return Vec::new();
        }
        vec![DictationAction::SendCommand(
            UiCommand::DictationStreamStart {
                dictation_id: id,
                format: DICTATION_AUDIO_FORMAT.to_owned(),
                context_terms: Vec::new(),
            },
        )]
    }

    /// Polls mic frames using internal elapsed time, advancing smoothing/VAD.
    pub fn poll_now(&mut self, connected: bool) -> Vec<DictationAction> {
        if !self.is_active() {
            return Vec::new();
        }
        let now = Instant::now();
        let dt = self
            .last_poll
            .map_or(1.0 / 60.0, |prev| now.saturating_duration_since(prev).as_secs_f32())
            .clamp(0.001, 0.1);
        self.last_poll = Some(now);
        self.poll(dt, connected)
    }

    /// Polls mic frames, advances smoothing/VAD, and emits daemon commands.
    pub fn poll(&mut self, dt: f32, connected: bool) -> Vec<DictationAction> {
        self.poll_at(dt, connected, Instant::now())
    }

    fn poll_at(&mut self, dt: f32, connected: bool, now: Instant) -> Vec<DictationAction> {
        let mut actions = Vec::new();
        let mut events = Vec::new();
        if let Some(ref cap) = self.capture {
            while let Ok(ev) = cap.rx.try_recv() {
                events.push(ev);
            }
        }

        let mut received_frame = false;
        for ev in events {
            match ev {
                MicEvent::BackendReady(name) => {
                    self.backend_name = Some(name);
                }
                MicEvent::Unavailable(reason) => {
                    if let Some(cap) = self.capture.take() {
                        cap.shutdown();
                    }
                    actions.extend(self.cancel_current());
                    self.phase = DictationPhase::Error(format!("Microphone unavailable ({reason})"));
                }
                MicEvent::Frame(frame) => {
                    received_frame = true;
                    actions.extend(self.ingest_frame(frame, connected));
                }
            }
        }

        // Smooth decay between mic frames so visuals glide at 60/120 fps.
        if !received_frame {
            let decay = (-dt * 7.5).exp();
            self.energy *= decay;
            for band in &mut self.bands {
                *band *= decay;
            }
        }

        if !connected && self.stream.is_some() {
            if let Some(draft) = self.on_disconnected() {
                actions.push(draft);
            }
            self.phase = DictationPhase::Error("The daemon is not connected".into());
            return actions;
        }

        if self.phase == DictationPhase::Recording && self.stream.is_none() {
            self.partial_text.clear();
            self.finish_session_state();
        }

        #[cfg(not(target_arch = "wasm32"))]
        while let Some(stream) = &self.stream
            && let Some(update) = stream.local.as_ref().and_then(tiny::Stream::poll)
        {
            let id = stream.id.clone();
            match update {
                Ok(tiny::Update::Partial(text)) => self.on_partial(&id, text),
                Ok(tiny::Update::Final(text)) => actions.extend(self.on_final(&id, text)),
                Err(err) => actions.extend(self.on_error(&id, err, false)),
            }
        }

        // Safety timeout if daemon never replies to finish, or if Transcribing lost its stream.
        if self.phase == DictationPhase::Transcribing {
            if let Some(ref stream) = self.stream {
                self.orphan_transcribing_since = None;
                let idle_expired = stream.finalizing_since.is_none_or(|since| {
                    now.saturating_duration_since(since) > stream.finalize_timeout
                });
                let hard_ceiling = DAEMON_FINALIZE_CEILING.saturating_add(FINALIZE_GRACE);
                let ceiling_expired = stream.finalize_started_at.is_some_and(|start| {
                    now.saturating_duration_since(start) > hard_ceiling
                });
                if idle_expired || ceiling_expired {
                    let fallback = self.partial_text.trim().to_owned();
                    actions.extend(self.cancel_current());
                    self.phase =
                        DictationPhase::Error("Timed out waiting for transcription".into());
                    if !fallback.is_empty() {
                        actions.push(DictationAction::DraftTranscript(fallback));
                    }
                }
            } else {
                let since = *self.orphan_transcribing_since.get_or_insert(now);
                if now.saturating_duration_since(since) > ORPHAN_TRANSCRIBING_TIMEOUT {
                    self.orphan_transcribing_since = None;
                    let fallback = self.partial_text.trim().to_owned();
                    self.partial_text.clear();
                    self.finish_session_state();
                    self.phase =
                        DictationPhase::Error("Timed out waiting for transcription".into());
                    if !fallback.is_empty() {
                        actions.push(DictationAction::DraftTranscript(fallback));
                    }
                }
            }
        } else {
            self.orphan_transcribing_since = None;
        }

        actions
    }

    /// Feeds one analyzed audio frame into the visualizer and VAD state machine.
    pub fn ingest_frame(&mut self, frame: AudioFrame, connected: bool) -> Vec<DictationAction> {
        let mut actions = Vec::new();

        // Fast attack, smooth release.
        let alpha = if frame.rms > self.energy { 0.55 } else { 0.24 };
        self.energy += (frame.rms - self.energy) * alpha;
        for (dst, &src) in self.bands.iter_mut().zip(frame.bands.iter()) {
            let a = if src > *dst { 0.62 } else { 0.26 };
            *dst += (src - *dst) * a;
        }

        let frame_dt = FRAME_SAMPLES as f32 / SAMPLE_RATE;
        // The speech threshold follows the noise floor of the room.
        // The music goes on meanwhile, and must not pass for speech either way.
        let music = self.playback * 0.5;
        let speech_start_thresh = (self.noise_floor * 2.5 + 0.095).clamp(0.11, 0.38) + music;
        let speech_keep_thresh = (self.noise_floor * 1.9 + 0.065).clamp(0.08, 0.28) + music;

        match self.phase {
            DictationPhase::Listening => {
                // Track ambient noise floor slowly when quiet.
                if frame.rms < speech_start_thresh {
                    self.noise_floor = self.noise_floor * 0.96 + frame.rms * 0.04;
                }
                if self.pre_roll.len() >= PRE_ROLL_FRAMES {
                    self.pre_roll.pop_front();
                }
                self.pre_roll.push_back(frame.pcm);

                if connected
                    && self.listen_mode == ListenMode::HandsFree
                    && frame.rms >= speech_start_thresh
                {
                    actions.extend(self.begin_recording(false));
                }
            }
            DictationPhase::Recording => {
                let mut should_finish = false;
                let mut should_cancel = false;
                let mut start_timed_out = false;
                if let Some(stream) = self.stream.as_mut() {
                    stream.recorded_frames += 1;
                    stream.pending_pcm.extend_from_slice(&frame.pcm);

                    let is_speech = frame.rms >= speech_keep_thresh;
                    if is_speech {
                        stream.speech_frames += 1;
                        stream.silence_secs = 0.0;
                    } else {
                        stream.silence_secs += frame_dt;
                    }

                    // Emit a chunk per 80 ms of buffered PCM.
                    let chunk_target = FRAME_BYTES * FRAMES_PER_CHUNK;
                    while stream.pending_pcm.len() >= chunk_target {
                        let chunk: Vec<u8> = stream.pending_pcm.drain(..chunk_target).collect();
                        if let Err(err) = stream.push_pcm(chunk, &mut actions) {
                            let id = stream.id.clone();
                            actions.extend(self.on_error(&id, err, false));
                            return actions;
                        }
                    }

                    start_timed_out = stream.queued_chunks.len() >= MAX_UNACKED_CHUNKS;
                    if stream.recorded_frames >= MAX_UTTERANCE_FRAMES {
                        stream.reached_limit = true;
                        should_finish = true;
                        actions.push(DictationAction::RecordingLimitReached);
                    } else if !stream.manual && stream.silence_secs >= HANDS_FREE_SILENCE_SECS {
                        should_finish = stream.speech_frames >= MIN_SPEECH_FRAMES
                            || !self.partial_text.trim().is_empty();
                        should_cancel = !should_finish;
                    }
                }
                if start_timed_out {
                    actions.extend(self.cancel_current());
                    self.phase = DictationPhase::Error("Dictation start was not acknowledged".into());
                } else if should_cancel {
                    actions.extend(self.cancel_current());
                } else if should_finish {
                    actions.extend(self.finish_recording());
                }
            }
            DictationPhase::Muted | DictationPhase::Transcribing | DictationPhase::Error(_) => {}
        }

        actions
    }

    pub fn on_ack(&mut self, dictation_id: &str, _ack_seq: i64) -> Vec<DictationAction> {
        let mut actions = Vec::new();
        let mut cancel_empty_id = None;
        if let Some(stream) = self.stream.as_mut() {
            if stream.id != dictation_id {
                return actions;
            }
            if !stream.acked {
                stream.acked = true;
                while let Some((seq, encoded)) = stream.queued_chunks.pop_front() {
                    actions.push(DictationAction::SendCommand(
                        UiCommand::DictationStreamChunk {
                            dictation_id: stream.id.clone(),
                            seq,
                            audio_base64: encoded,
                            format: DICTATION_AUDIO_FORMAT.to_owned(),
                        },
                    ));
                }
                if stream.finish_when_acked {
                    stream.finish_when_acked = false;
                    if stream.next_seq > 0 {
                        let now = Instant::now();
                        stream.finalizing_since = Some(now);
                        stream.finalize_started_at.get_or_insert(now);
                        let final_seq = stream.next_seq - 1;
                        actions.push(DictationAction::SendCommand(
                            UiCommand::DictationStreamFinish {
                                dictation_id: stream.id.clone(),
                                final_seq,
                            },
                        ));
                    } else {
                        cancel_empty_id = Some(stream.id.clone());
                    }
                }
            }
        }
        if let Some(id) = cancel_empty_id {
            self.stream = None;
            self.partial_text.clear();
            self.orphan_transcribing_since = None;
            self.finish_session_state();
            actions.push(DictationAction::SendCommand(
                UiCommand::DictationStreamCancel { dictation_id: id },
            ));
        }
        actions
    }

    pub fn on_finish_accepted(&mut self, dictation_id: &str, timeout_ms: u64) {
        if let Some(stream) = self.stream.as_mut()
            && stream.id == dictation_id
            && stream.finalizing_since.is_some()
        {
            let now = Instant::now();
            stream.finalizing_since = Some(now);
            stream.finalize_started_at.get_or_insert(now);
            stream.finalize_timeout = Duration::from_millis(timeout_ms)
                .clamp(FINALIZE_TIMEOUT, DAEMON_FINALIZE_CEILING)
                .saturating_add(FINALIZE_GRACE);
        }
    }

    pub fn on_partial(&mut self, dictation_id: &str, text: String) {
        if let Some(stream) = self.stream.as_mut()
            && stream.id == dictation_id
        {
            let progressed = text != self.partial_text && !text.trim().is_empty();
            self.partial_text = text;
            if progressed && stream.finalizing_since.is_some() {
                stream.finalizing_since = Some(Instant::now());
            }
        }
    }

    pub fn on_final(&mut self, dictation_id: &str, text: String) -> Option<DictationAction> {
        let stream = self.stream.as_ref().filter(|stream| stream.id == dictation_id)?;
        let draft = stream.reached_limit;
        let trimmed = if draft && text.trim().is_empty() {
            self.partial_text.trim().to_owned()
        } else {
            text.trim().to_owned()
        };
        self.stream = None;
        self.orphan_transcribing_since = None;
        self.partial_text.clear();
        self.finish_session_state();
        (!trimmed.is_empty()).then(|| {
            if draft {
                DictationAction::DraftTranscript(trimmed)
            } else {
                DictationAction::FinalTranscript(trimmed)
            }
        })
    }

    pub fn on_error(&mut self, dictation_id: &str, error: String, retryable: bool) -> Option<DictationAction> {
        let matches = self.stream.as_ref().is_some_and(|s| s.id == dictation_id);
        if !matches {
            return None;
        }
        self.stream = None;
        self.orphan_transcribing_since = None;
        let partial = std::mem::take(&mut self.partial_text).trim().to_owned();
        self.release_output_mute();
        if retryable && self.keep_mic_warm && self.capture.is_some() && self.listen_mode == ListenMode::HandsFree {
            // Brief retryable glitch (e.g., empty audio segment): return to listening quietly.
            self.phase = DictationPhase::Listening;
        } else {
            // Close mic until user retries.
            self.keep_mic_warm = false;
            self.finish_session_state();
            self.phase = DictationPhase::Error(error);
        }
        (!partial.is_empty()).then_some(DictationAction::DraftTranscript(partial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn local_recording_never_sends_commands_even_when_cancelled_or_settings_change() {
        let mut c = DictationController::with_mute_output(false);
        c.tinyasr = true;
        assert!(c.begin_recording(true).is_empty());
        c.tinyasr = false;
        assert!(c.ingest_frame(synthetic_frame(0.5, 440.), true).is_empty());
        assert!(c.cancel_current().is_empty());
        assert!(c.stream_id().is_none());
        assert!(matches!(c.begin_recording(true).as_slice(), [DictationAction::SendCommand(UiCommand::DictationStreamStart { .. })]));
        assert_eq!(c.cancel_current().len(), 1);
    }

    fn synthetic_frame(amplitude: f32, freq_hz: f32) -> AudioFrame {
        let mut pcm = Vec::with_capacity(FRAME_BYTES);
        for i in 0..FRAME_SAMPLES {
            let t = i as f32 / SAMPLE_RATE;
            let s = ((t * freq_hz * TAU).sin() * amplitude * 32767.0)
                .clamp(-32768.0, 32767.0) as i16;
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        analyze_pcm16_frame(&pcm)
    }

    #[test]
    fn spectral_analyzer_detects_energy_and_frequency_band() {
        let silent = synthetic_frame(0.0, 440.0);
        assert!(silent.rms < 0.001);
        assert!(silent.bands.iter().all(|&b| b < 0.001));

        let tone = synthetic_frame(0.35, 1000.0);
        assert!(tone.rms > 0.3);
        let peak_band = tone
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(idx, _)| idx)
            .unwrap();
        // Band 11 is 1030 Hz.
        assert!((peak_band as isize - 11).abs() <= 1, "peak band was {peak_band}");
    }

    #[test]
    fn hands_free_vad_starts_streams_and_finalizes_after_silence() {
        let mut ctrl = DictationController::new();
        ctrl.listen_mode = ListenMode::HandsFree;
        ctrl.phase = DictationPhase::Listening;

        // Ambient quiet frames build pre-roll without triggering recording.
        for _ in 0..5 {
            let acts = ctrl.ingest_frame(synthetic_frame(0.002, 200.0), true);
            assert!(acts.is_empty());
            assert_eq!(ctrl.phase, DictationPhase::Listening);
        }

        // Loud speech frame triggers DictationStreamStart.
        let acts = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
        assert_eq!(ctrl.phase, DictationPhase::Recording);
        let dict_id = match acts.first() {
            Some(DictationAction::SendCommand(UiCommand::DictationStreamStart {
                dictation_id,
                ..
            })) => dictation_id.clone(),
            other => panic!("expected DictationStreamStart, got {other:?}"),
        };

        // Feed more speech before ack. Chunks should queue until acked.
        for _ in 0..6 {
            let acts = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
            assert!(acts.is_empty());
        }

        // Ack flushes queued chunks in sequence order.
        let flushed = ctrl.on_ack(&dict_id, -1);
        assert!(!flushed.is_empty());
        assert!(matches!(
            flushed.first(),
            Some(DictationAction::SendCommand(UiCommand::DictationStreamChunk { seq: 0, .. }))
        ));

        ctrl.on_partial(&dict_id, "refactor the renderer".to_owned());
        assert_eq!(ctrl.partial_text, "refactor the renderer");

        // Feed enough silence to finalize the hands-free utterance.
        let silence = synthetic_frame(0.001, 200.0);
        let mut saw_finish = false;
        for _ in 0..=(HANDS_FREE_SILENCE_SECS as usize * FRAMES_PER_SECOND) {
            let acts = ctrl.ingest_frame(silence.clone(), true);
            if acts.iter().any(|a| {
                matches!(
                    a,
                    DictationAction::SendCommand(UiCommand::DictationStreamFinish { .. })
                )
            }) {
                saw_finish = true;
                break;
            }
        }
        assert!(saw_finish);
        assert_eq!(ctrl.phase, DictationPhase::Transcribing);

        // Final transcript clears stream and emits FinalTranscript.
        let final_act = ctrl.on_final(&dict_id, "  refactor the renderer  ".to_owned());
        assert!(matches!(
            final_act,
            Some(DictationAction::FinalTranscript(ref s)) if s == "refactor the renderer"
        ));
    }

    #[test]
    fn music_from_the_loudspeakers_does_not_start_a_message() {
        let mut ctrl = DictationController::new();
        ctrl.listen_mode = ListenMode::HandsFree;
        ctrl.phase = DictationPhase::Listening;
        let heard = synthetic_frame(0.05, 440.0);
        assert!(heard.rms > 0.11 && heard.rms < 0.5, "{}", heard.rms);
        ctrl.playback = 0.8;
        assert!(ctrl.ingest_frame(heard.clone(), true).is_empty());
        ctrl.playback = 0.0;
        assert!(!ctrl.ingest_frame(heard, true).is_empty());
    }

    #[test]
    fn music_from_the_loudspeakers_does_not_keep_a_message_open() {
        let heard = synthetic_frame(0.05, 440.0);
        let is_open = |playback| {
            let mut ctrl = DictationController::new();
            ctrl.listen_mode = ListenMode::HandsFree;
            ctrl.phase = DictationPhase::Listening;
            ctrl.playback = playback;
            for _ in 0..8 {
                let _ = ctrl.ingest_frame(synthetic_frame(0.6, 440.0), true);
            }
            assert!(ctrl.is_recording());
            let id = ctrl.stream_id().unwrap().to_owned();
            let _ = ctrl.on_ack(&id, -1);
            for _ in 0..=(HANDS_FREE_SILENCE_SECS as usize * FRAMES_PER_SECOND) {
                let _ = ctrl.ingest_frame(heard.clone(), true);
            }
            ctrl.is_recording()
        };
        assert!(is_open(0.0), "a voice as loud as that keeps it open");
        assert!(!is_open(0.6));
    }

    /// An open microphone without a recorder behind it, and what tells it to stop.
    pub(super) fn open_mic() -> (MicCapture, Arc<AtomicBool>) {
        let stop = Arc::new(AtomicBool::new(false));
        (MicCapture { stop: Arc::clone(&stop), child: Arc::default(), rx: bounded(1).1 }, stop)
    }

    #[test]
    fn a_lasting_error_closes_the_microphone_in_hands_free_mode_too() {
        let mut ctrl = DictationController::new();
        ctrl.listen_mode = ListenMode::HandsFree;
        for (retryable, closes) in [(true, false), (false, true)] {
            let (mic, stopped) = open_mic();
            (ctrl.capture, ctrl.keep_mic_warm) = (Some(mic), true);
            let _ = ctrl.begin_recording(false);
            let id = ctrl.stream.as_ref().unwrap().id.clone();
            let _ = ctrl.on_error(&id, "no".to_owned(), retryable);
            assert_eq!(stopped.load(Ordering::Acquire), closes);
            assert_eq!(ctrl.capture.is_none(), closes);
        }
        assert_eq!(ctrl.phase, DictationPhase::Error("no".to_owned()));
    }

    #[test]
    fn entering_or_leaving_vibe_mode_while_recording_closes_the_microphone_and_delivers_nothing() {
        use crate::client::{DaemonClientHandle, DaemonEvent};
        for leaves in [false, true] {
            let ctx = egui::Context::default();
            let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            let mut state = crate::state::AppState::new(
                "ws://127.0.0.1:1/ws".to_owned(),
                None,
                crate::theme::ThemeKind::HexuDark,
                fastframe_text::detect(),
                Some(DaemonClientHandle { cmd_tx, event_rx }),
                crate::config::AppConfig::default(),
            );
            state.selected_agent_id = Some("a".to_owned());
            if leaves {
                state.enter_vibe_mode(&ctx);
            }
            let (mic, stopped) = open_mic();
            state.dictation.capture = Some(mic);
            state.dictation.keep_mic_warm = leaves;
            let _ = state.dictation.begin_recording(true);
            let id = state.dictation.stream.as_ref().unwrap().id.clone();
            while sent.try_recv().is_ok() {}

            state.toggle_vibe_mode(&ctx);
            assert!(stopped.load(Ordering::Acquire) && !state.dictation.is_active());
            // The daemon had already finished it.
            events.send(DaemonEvent::DictationFinal { dictation_id: id.clone(), text: "late".to_owned() }).unwrap();
            state.drain_daemon_events(&ctx);
            assert_eq!(state.composer_text, "");
            let sent: Vec<UiCommand> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
            let canceled = |c: &&UiCommand| matches!(c, UiCommand::DictationStreamCancel { dictation_id } if *dictation_id == id);
            assert_eq!(sent.iter().filter(canceled).count(), 1);
            assert!(!sent.iter().any(|c| matches!(c, UiCommand::SendMessage { .. })));
        }
    }

    #[test]
    fn long_dictation_delivers_one_complete_message_to_chat_and_manager() {
        use crate::client::{DaemonClientHandle, DaemonEvent};
        use crate::protocol::AgentSnapshot;
        use crate::state::{AgentEntry, AppState, ConnectionState};

        for (manager, at_limit) in [(false, false), (true, false), (false, true), (true, true)] {
            let ctx = egui::Context::default();
            let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            let mut state = AppState::new(
                "ws://127.0.0.1:1/ws".into(),
                None,
                crate::theme::ThemeKind::HexuDark,
                fastframe_text::detect(),
                Some(DaemonClientHandle { cmd_tx, event_rx }),
                crate::config::AppConfig::default(),
            );
            state.connection = ConnectionState::Connected(Default::default());
            let snapshot = AgentSnapshot { id: "target".into(), ..Default::default() };
            state.agents.insert(snapshot.id.clone(), AgentEntry::from_snapshot(snapshot, None));
            state.select_agent("target".into());
            state.plugins_listed = true;
            state.plugins.push(crate::plugins::PluginListItem {
                id: crate::manager::PLUGIN.into(),
                enabled: true,
                status: "running".into(),
                ..Default::default()
            });
            state.manager.agent_id = Some("target".into());
            if manager {
                state.open_manager_dictation(&ctx);
                state.manager.dictation.text = "Draft".into();
            } else {
                state.toggle_dictation(&ctx);
                state.composer_text = "Draft".into();
            }

            let id = state.dictation.stream_id().unwrap().to_owned();
            let _ = state.dictation.on_ack(&id, -1);
            let speech = synthetic_frame(0.35, 440.0);
            let silence = synthetic_frame(0.0, 440.0);
            let frames = if at_limit { MAX_UTTERANCE_FRAMES } else { 190 * FRAMES_PER_SECOND };
            let mut next_seq = 0;
            let mut transcript = String::new();
            for index in 0..frames {
                let second = index / FRAMES_PER_SECOND;
                let frame = if second % 20 < 15 { &speech } else { &silence };
                let actions = state.dictation.ingest_frame(frame.clone(), true);
                for action in &actions {
                    if let DictationAction::SendCommand(UiCommand::DictationStreamChunk { seq, .. }) = action {
                        assert_eq!(*seq, next_seq);
                        next_seq += 1;
                    }
                }
                state.apply_dictation_actions(&ctx, actions);
                while let Ok(command) = sent.try_recv() {
                    assert!(!matches!(command, UiCommand::SendMessage { .. }));
                    if let UiCommand::DictationStreamFinish { final_seq, .. } = command {
                        assert_eq!(index + 1, frames);
                        assert!(at_limit);
                        assert_eq!(final_seq + 1, next_seq);
                    }
                }
                if index + 1 < frames {
                    assert!(state.dictation.is_recording(), "recording stopped at frame {index}");
                    let stream = state.dictation.stream.as_ref().unwrap();
                    assert!(stream.queued_chunks.is_empty());
                    assert!(stream.pending_pcm.len() < FRAME_BYTES * FRAMES_PER_CHUNK);
                }
                if (index + 1) % (15 * FRAMES_PER_SECOND) == 0 {
                    if !transcript.is_empty() {
                        transcript.push(' ');
                    }
                    transcript.push_str(&format!("Segment {}", (index + 1) / (15 * FRAMES_PER_SECOND)));
                    state.dictation.on_partial(&id, transcript.clone());
                    assert_eq!(state.dictation.partial_text, transcript);
                }
                if at_limit && index + 1 == MAX_UTTERANCE_FRAMES - LIMIT_WARNING_SECS * FRAMES_PER_SECOND {
                    assert_eq!(state.dictation.recording_limit_warning(), Some(60));
                }
                if at_limit && index == MAX_UTTERANCE_FRAMES - LIMIT_WARNING_SECS * FRAMES_PER_SECOND - 2 {
                    assert_eq!(state.dictation.recording_limit_warning(), None);
                }
            }

            if at_limit {
                assert!(state.dictation.is_transcribing());
                assert!(state.dictation.reached_recording_limit());
                if manager {
                    state.release_manager_dictation_hold(&ctx, true);
                    assert!(!state.submit_manager_dictation(&ctx));
                }
            } else if manager {
                state.release_manager_dictation_hold(&ctx, true);
                assert!(state.manager.dictation.auto_send_on_final);
            } else {
                state.finish_dictation(&ctx);
            }
            assert!(state.dictation.is_transcribing());
            let since = state.dictation.stream.as_ref().unwrap().finalizing_since.unwrap();
            assert!(state.dictation.poll_at(0.0, true, since + Duration::from_secs(30)).is_empty());
            events.send(DaemonEvent::DictationFinishAccepted {
                dictation_id: id.clone(),
                timeout_ms: 600_000,
            }).unwrap();
            state.drain_daemon_events(&ctx);
            let since = state.dictation.stream.as_ref().unwrap().finalizing_since.unwrap();
            assert!(state.dictation.poll_at(0.0, true, since + Duration::from_secs(601)).is_empty());
            assert!(state.dictation.is_transcribing());

            transcript.push_str(" Final words.");
            let expected = format!("Draft {transcript}");
            events.send(DaemonEvent::DictationFinal { dictation_id: id.clone(), text: transcript.clone() }).unwrap();
            events.send(DaemonEvent::DictationFinal { dictation_id: id, text: transcript }).unwrap();
            state.drain_daemon_events(&ctx);

            if manager && at_limit {
                state.release_manager_dictation_hold(&ctx, true);
                assert_eq!(state.manager.dictation.text, expected);
                assert!(state.manager.dictation.open);
                assert!(std::iter::from_fn(|| sent.try_recv().ok()).all(|c| !matches!(c, UiCommand::SendMessage { .. })));
                assert!(state.submit_manager_dictation(&ctx));
            } else if !manager {
                assert_eq!(state.composer_text, expected);
                assert!(std::iter::from_fn(|| sent.try_recv().ok()).all(|c| !matches!(c, UiCommand::SendMessage { .. })));
                state.send_composer_message();
            }
            let messages: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).filter_map(|cmd| match cmd {
                UiCommand::SendMessage { agent_id, text, .. } => Some((agent_id, text)),
                _ => None,
            }).collect();
            let [(agent_id, message)] = messages.as_slice() else {
                panic!("expected one complete message, got {messages:?}");
            };
            assert_eq!(agent_id, "target");
            if manager {
                let attachment = message.strip_prefix(&expected).expect("complete transcript prefix");
                assert!(attachment.starts_with("\n\n<hexu-ui-context>\n"));
                assert!(attachment.ends_with("\n</hexu-ui-context>"));
                assert_eq!(attachment.matches("<hexu-ui-context>").count(), 1);
            } else {
                assert_eq!(message, &expected);
            }
        }
    }

    #[test]
    fn dictation_bounds_audio_while_waiting_for_start_ack() {
        let mut ctrl = DictationController::with_mute_output(false);
        let _ = ctrl.begin_recording(true);
        let frame = synthetic_frame(0.35, 440.0);
        for _ in 0..MAX_UNACKED_CHUNKS * FRAMES_PER_CHUNK - 1 {
            assert!(ctrl.ingest_frame(frame.clone(), true).is_empty());
            assert!(ctrl.is_recording());
        }
        assert!(matches!(
            ctrl.ingest_frame(frame, true).as_slice(),
            [DictationAction::SendCommand(UiCommand::DictationStreamCancel { .. })]
        ));
        assert!(matches!(ctrl.phase, DictationPhase::Error(_)));
        assert!(ctrl.stream.is_none());
    }

    #[test]
    fn one_shot_dictation_mutes_after_final_or_cancel() {
        let mut ctrl = DictationController::new();
        // Simulate one-shot manual recording without an OS capture process.
        ctrl.keep_mic_warm = false;
        let start = ctrl.begin_recording(true);
        let dict_id = match start.first() {
            Some(DictationAction::SendCommand(UiCommand::DictationStreamStart {
                dictation_id,
                ..
            })) => dictation_id.clone(),
            other => panic!("expected start, got {other:?}"),
        };
        assert!(ctrl.is_active());
        assert!(ctrl.is_recording());

        let _ = ctrl.on_ack(&dict_id, -1);
        for _ in 0..4 {
            let _ = ctrl.ingest_frame(synthetic_frame(0.3, 440.0), true);
        }
        let finish = ctrl.finish_recording();
        assert!(finish.iter().any(|a| matches!(
            a,
            DictationAction::SendCommand(UiCommand::DictationStreamFinish { .. })
        )));
        assert!(ctrl.is_transcribing());

        let out = ctrl.on_final(&dict_id, "add tests".to_owned());
        assert!(matches!(
            out,
            Some(DictationAction::FinalTranscript(ref s)) if s == "add tests"
        ));
        assert!(!ctrl.is_active());
        assert_eq!(ctrl.phase, DictationPhase::Muted);
    }

    #[derive(Clone, Default)]
    struct MockMuteState {
        muted: bool,
        query_count: usize,
        set_calls: Vec<bool>,
        fail_query: bool,
        fail_mute: bool,
    }

    struct MockMuteBackend {
        state: Arc<Mutex<MockMuteState>>,
    }

    impl SystemAudioMuteBackend for MockMuteBackend {
        fn is_muted(&mut self) -> Result<bool, String> {
            let mut s = self.state.lock().unwrap();
            s.query_count += 1;
            if s.fail_query {
                return Err("mock query failure".into());
            }
            Ok(s.muted)
        }

        fn set_muted(&mut self, muted: bool) -> Result<(), String> {
            let mut s = self.state.lock().unwrap();
            s.set_calls.push(muted);
            if muted && s.fail_mute {
                return Err("mock mute failure".into());
            }
            s.muted = muted;
            Ok(())
        }
    }

    struct SyncMockMuteDriver {
        machine: Mutex<MuteStateMachine<MockMuteBackend>>,
    }

    impl SyncMockMuteDriver {
        fn new(state: Arc<Mutex<MockMuteState>>) -> Arc<Self> {
            Arc::new(Self {
                machine: Mutex::new(MuteStateMachine::new(MockMuteBackend { state })),
            })
        }
    }

    impl OutputMuteDriver for SyncMockMuteDriver {
        fn acquire(&self, token: u64) {
            self.machine.lock().unwrap().acquire(token);
        }

        fn release(&self, token: u64) {
            self.machine.lock().unwrap().release(token);
        }
    }

    fn controller_with_mock_mute(
        enabled: bool,
        initial_muted: bool,
    ) -> (DictationController, Arc<Mutex<MockMuteState>>) {
        let mock_state = Arc::new(Mutex::new(MockMuteState {
            muted: initial_muted,
            ..Default::default()
        }));
        let mut ctrl = DictationController::with_mute_output(enabled);
        ctrl.output_mute_driver = SyncMockMuteDriver::new(Arc::clone(&mock_state));
        (ctrl, mock_state)
    }

    #[test]
    fn output_mute_mutes_unmuted_speakers_and_restores_on_finish_cancel_error_and_drop() {
        let (mut ctrl, mock) = controller_with_mock_mute(true, false);

        // 1. Finish recording restores speakers immediately when entering Transcribing.
        let start = ctrl.begin_recording(true);
        let id = match start.first() {
            Some(DictationAction::SendCommand(UiCommand::DictationStreamStart {
                dictation_id,
                ..
            })) => dictation_id.clone(),
            other => panic!("expected start, got {other:?}"),
        };
        assert!(mock.lock().unwrap().muted);
        assert_eq!(mock.lock().unwrap().set_calls, vec![true]);

        let _ = ctrl.on_ack(&id, -1);
        let _ = ctrl.ingest_frame(synthetic_frame(0.3, 440.0), true);
        let _ = ctrl.finish_recording();
        assert!(ctrl.is_transcribing());
        assert!(!mock.lock().unwrap().muted, "speakers must unmute when recording stops");
        assert_eq!(mock.lock().unwrap().set_calls, vec![true, false]);
        let _ = ctrl.on_final(&id, "done".into());

        // 2. Cancel restores speakers.
        let _ = ctrl.begin_recording(true);
        assert!(mock.lock().unwrap().muted);
        let _ = ctrl.cancel_current();
        assert!(!mock.lock().unwrap().muted);

        // 3. Error (retryable and fatal) restores speakers.
        for retryable in [true, false] {
            let start = ctrl.begin_recording(true);
            let err_id = match start.first() {
                Some(DictationAction::SendCommand(UiCommand::DictationStreamStart {
                    dictation_id,
                    ..
                })) => dictation_id.clone(),
                other => panic!("expected start, got {other:?}"),
            };
            assert!(mock.lock().unwrap().muted);
            let _ = ctrl.on_error(&err_id, "failed".into(), retryable);
            assert!(!mock.lock().unwrap().muted);
        }

        // 4. RAII Drop while recording ALWAYS restores speakers.
        let _ = ctrl.begin_recording(true);
        assert!(mock.lock().unwrap().muted);
        drop(ctrl);
        assert!(!mock.lock().unwrap().muted, "drop must restore unmuted state");
    }

    #[test]
    fn output_mute_never_unmutes_speakers_that_were_already_muted() {
        let (mut ctrl, mock) = controller_with_mock_mute(true, true);

        let _ = ctrl.begin_recording(true);
        assert_eq!(mock.lock().unwrap().query_count, 1);
        assert!(mock.lock().unwrap().set_calls.is_empty(), "must not mute already muted speakers");
        assert!(mock.lock().unwrap().muted);

        let _ = ctrl.cancel_current();
        assert!(mock.lock().unwrap().set_calls.is_empty(), "must not unmute speakers that were already muted");
        assert!(mock.lock().unwrap().muted);

        let _ = ctrl.begin_recording(true);
        drop(ctrl);
        assert!(mock.lock().unwrap().set_calls.is_empty());
        assert!(mock.lock().unwrap().muted);
    }

    #[test]
    fn toggling_mute_output_while_dictating_off_skips_output_muting_completely() {
        let (mut ctrl, mock) = controller_with_mock_mute(false, false);
        assert!(!ctrl.mute_output_while_dictating());

        let start = ctrl.begin_recording(true);
        let id = match start.first() {
            Some(DictationAction::SendCommand(UiCommand::DictationStreamStart {
                dictation_id,
                ..
            })) => dictation_id.clone(),
            other => panic!("expected start, got {other:?}"),
        };
        let _ = ctrl.on_ack(&id, -1);
        let _ = ctrl.ingest_frame(synthetic_frame(0.3, 440.0), true);
        let _ = ctrl.finish_recording();
        let _ = ctrl.on_final(&id, "hello".into());
        let _ = ctrl.stop_all();
        drop(ctrl);

        let state = mock.lock().unwrap();
        assert_eq!(state.query_count, 0, "must not query OS audio when disabled");
        assert!(state.set_calls.is_empty(), "must not call set_muted when disabled");
        assert!(!state.muted);
    }

    #[test]
    fn toggling_mute_output_off_mid_recording_restores_speakers_immediately() {
        let (mut ctrl, mock) = controller_with_mock_mute(true, false);

        let _ = ctrl.begin_recording(true);
        assert!(mock.lock().unwrap().muted);
        assert_eq!(mock.lock().unwrap().set_calls, vec![true]);

        ctrl.set_mute_output_while_dictating(false);
        assert!(!mock.lock().unwrap().muted, "turning off setting must restore speakers immediately");
        assert_eq!(mock.lock().unwrap().set_calls, vec![true, false]);

        // Finishing recording afterwards must not emit a duplicate unmute call.
        let _ = ctrl.cancel_current();
        assert_eq!(mock.lock().unwrap().set_calls, vec![true, false]);
    }

    #[test]
    fn output_mute_backend_errors_do_not_leave_stale_restore_state() {
        let (mut ctrl, mock) = controller_with_mock_mute(true, false);
        mock.lock().unwrap().fail_query = true;
        let _ = ctrl.begin_recording(true);
        let _ = ctrl.cancel_current();
        assert!(mock.lock().unwrap().set_calls.is_empty());

        mock.lock().unwrap().fail_query = false;
        mock.lock().unwrap().fail_mute = true;
        let _ = ctrl.begin_recording(true);
        let _ = ctrl.cancel_current();
        assert_eq!(mock.lock().unwrap().set_calls, vec![true]);
    }

    #[test]
    fn output_mute_parsers_handle_wpctl_pactl_and_macos_outputs() {
        assert_eq!(parse_wpctl_muted("Volume: 0.65\n"), Some(false));
        assert_eq!(parse_wpctl_muted("Volume: 0.65 [MUTED]\n"), Some(true));
        assert_eq!(parse_wpctl_muted("error"), None);

        assert_eq!(parse_pactl_muted("Mute: no\n"), Some(false));
        assert_eq!(parse_pactl_muted("Mute: yes\n"), Some(true));
        assert_eq!(parse_pactl_muted("invalid"), None);

        assert_eq!(parse_macos_muted("true\n"), Some(true));
        assert_eq!(parse_macos_muted("false\n"), Some(false));
        assert_eq!(parse_macos_muted("missing value"), None);
    }

    #[test]
    fn finish_accepted_uses_daemon_timeout_and_resets_on_partial_progress() {
        let mut ctrl = DictationController::with_mute_output(false);
        let _ = ctrl.begin_recording(true);
        let id = ctrl.stream_id().unwrap().to_owned();
        let _ = ctrl.on_ack(&id, -1);
        let _ = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
        let _ = ctrl.finish_recording();
        assert!(ctrl.is_transcribing());

        // Short utterance: daemon advertises 90s idle timeout. hexu-ui must not inflate it to 30m.
        ctrl.on_finish_accepted(&id, 90_000);
        let since = ctrl.stream.as_ref().unwrap().finalizing_since.unwrap();
        assert!(ctrl.poll_at(0.0, true, since + Duration::from_secs(92)).is_empty());
        assert!(ctrl.is_transcribing());

        // New partial progress refreshes the idle deadline.
        ctrl.on_partial(&id, "hi".to_owned());
        let refreshed = ctrl.stream.as_ref().unwrap().finalizing_since.unwrap();
        assert!(ctrl.poll_at(0.0, true, refreshed + Duration::from_secs(92)).is_empty());
        assert!(ctrl.is_transcribing());

        // Past daemon timeout + grace without further progress times out and preserves partial.
        let acts = ctrl.poll_at(0.0, true, refreshed + Duration::from_secs(94));
        assert!(!ctrl.is_transcribing());
        assert!(ctrl.stream.is_none());
        assert!(matches!(ctrl.phase, DictationPhase::Error(_)));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::SendCommand(UiCommand::DictationStreamCancel { dictation_id })
            if dictation_id == &id
        )));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::DraftTranscript(text) if text == "hi"
        )));
    }

    #[test]
    fn finish_before_ack_times_out_when_ack_never_arrives() {
        let mut ctrl = DictationController::with_mute_output(false);
        let _ = ctrl.begin_recording(true);
        let id = ctrl.stream_id().unwrap().to_owned();
        // Record audio and finish BEFORE any DictationStreamAck arrives.
        let _ = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
        let finish_acts = ctrl.finish_recording();
        assert!(finish_acts.is_empty(), "finish defers until start ack");
        assert!(ctrl.is_transcribing());
        assert!(ctrl.stream.as_ref().unwrap().finish_when_acked);

        let since = ctrl.stream.as_ref().unwrap().finalizing_since.unwrap();
        let timeout = ctrl.stream.as_ref().unwrap().finalize_timeout;
        assert!(timeout <= Duration::from_secs(20));

        let acts = ctrl.poll_at(0.0, true, since + timeout + Duration::from_secs(1));
        assert!(!ctrl.is_transcribing());
        assert!(ctrl.stream.is_none());
        assert!(matches!(ctrl.phase, DictationPhase::Error(_)));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::SendCommand(UiCommand::DictationStreamCancel { dictation_id })
            if dictation_id == &id
        )));
    }

    #[test]
    fn orphan_transcribing_without_stream_recovers_via_cancel_and_timeout() {
        // 1. Explicit cancel clears Transcribing even when stream is None.
        let mut ctrl = DictationController::with_mute_output(false);
        ctrl.phase = DictationPhase::Transcribing;
        ctrl.partial_text = "hi".to_owned();
        let acts = ctrl.cancel_current();
        assert!(acts.is_empty());
        assert_eq!(ctrl.phase, DictationPhase::Muted);
        assert!(ctrl.partial_text.is_empty());
        assert!(!ctrl.is_active());

        // 2. Safety poll timeout also clears orphan Transcribing and keeps partial as draft.
        ctrl.phase = DictationPhase::Transcribing;
        ctrl.partial_text = "hi".to_owned();
        let t0 = Instant::now();
        assert!(ctrl.poll_at(0.0, true, t0).is_empty());
        assert!(ctrl.is_transcribing());
        let acts = ctrl.poll_at(0.0, true, t0 + ORPHAN_TRANSCRIBING_TIMEOUT + Duration::from_secs(1));
        assert!(!ctrl.is_transcribing());
        assert!(matches!(ctrl.phase, DictationPhase::Error(_)));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::DraftTranscript(text) if text == "hi"
        )));
    }

    #[test]
    fn disconnect_and_offline_poll_clear_recording_and_transcribing_streams() {
        let (mut ctrl, mock) = controller_with_mock_mute(true, false);

        // 1. Disconnect during Recording releases mute, clears stream, preserves partial.
        let _ = ctrl.begin_recording(true);
        let id = ctrl.stream_id().unwrap().to_owned();
        assert!(mock.lock().unwrap().muted);
        ctrl.on_partial(&id, "hello".to_owned());
        let draft = ctrl.on_disconnected();
        assert!(matches!(draft, Some(DictationAction::DraftTranscript(ref s)) if s == "hello"));
        assert!(!ctrl.is_active());
        assert_eq!(ctrl.phase, DictationPhase::Muted);
        assert!(!mock.lock().unwrap().muted);

        // 2. Disconnect during Transcribing (even after finish_accepted) clears immediately.
        let _ = ctrl.begin_recording(true);
        let id = ctrl.stream_id().unwrap().to_owned();
        let _ = ctrl.on_ack(&id, -1);
        let _ = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
        let _ = ctrl.finish_recording();
        ctrl.on_finish_accepted(&id, 90_000);
        ctrl.on_partial(&id, "hi".to_owned());
        let draft = ctrl.on_disconnected();
        assert!(matches!(draft, Some(DictationAction::DraftTranscript(ref s)) if s == "hi"));
        assert!(!ctrl.is_transcribing());
        assert!(!ctrl.is_active());
        assert!(ctrl.stream.is_none());

        // 3. Polling with connected=false while a stream is open aborts immediately.
        let _ = ctrl.begin_recording(true);
        let id = ctrl.stream_id().unwrap().to_owned();
        let _ = ctrl.on_ack(&id, -1);
        let _ = ctrl.ingest_frame(synthetic_frame(0.35, 440.0), true);
        let _ = ctrl.finish_recording();
        ctrl.on_partial(&id, "offline partial".to_owned());
        let acts = ctrl.poll_at(0.0, false, Instant::now());
        assert!(!ctrl.is_transcribing());
        assert!(ctrl.stream.is_none());
        assert!(matches!(ctrl.phase, DictationPhase::Error(_)));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::DraftTranscript(text) if text == "offline partial"
        )));
    }

    #[test]
    fn start_one_shot_replaces_stale_stream_and_finish_without_stream_recovers() {
        let mut ctrl = DictationController::with_mute_output(false);
        ctrl.phase = DictationPhase::Recording;
        let acts = ctrl.finish_recording();
        assert!(acts.is_empty());
        assert_eq!(ctrl.phase, DictationPhase::Muted);

        let _ = ctrl.begin_recording(true);
        let old_id = ctrl.stream_id().unwrap().to_owned();
        let acts = ctrl.start_one_shot(None, true);
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::SendCommand(UiCommand::DictationStreamCancel { dictation_id })
            if dictation_id == &old_id
        )));
        assert!(acts.iter().any(|a| matches!(
            a,
            DictationAction::SendCommand(UiCommand::DictationStreamStart { dictation_id, .. })
            if dictation_id != &old_id
        )));
        assert!(ctrl.is_recording());
        assert_ne!(ctrl.stream_id(), Some(old_id.as_str()));
    }
}

#[cfg(test)]
mod microphone_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn named_inputs_exclude_monitor_sources_and_select_matching_capture_device() {
        let listing = "21\talsa_input.usb\tPipeWire\tSUSPENDED\n\
                       13\talsa_output.monitor\tPipeWire\tIDLE\n\
                       14\talsa_input.internal\tPipeWire\tRUNNING\n\
                       21\talsa_input.usb\tPipeWire\tSUSPENDED\n";
        assert_eq!(parse_input_devices(listing), ["alsa_input.internal", "alsa_input.usb"]);
        assert_eq!(capture_device_arg("pw-record", None), Some(None));
        assert_eq!(
            capture_device_arg("parec", Some("alsa_input.usb")),
            Some(Some("--device=alsa_input.usb".into())),
        );
        assert_eq!(capture_device_arg("pw-record", Some("alsa_input.usb")), None);
    }

    #[test]
    fn input_level_rises_quickly_and_decays_smoothly() {
        let rising = smooth_mic_level(0.0, 1.0);
        assert!(rising > 0.5 && rising < 1.0);
        let settled = smooth_mic_level(rising, 1.0);
        assert!(settled > rising && settled < 1.0);
        let falling = smooth_mic_level(settled, 0.0);
        assert!(falling > settled * 0.5 && falling < settled);
        let quiet = (0..100).fold(falling, |level, _| smooth_mic_level(level, 0.0));
        assert!(quiet < 0.001);
    }
}
