use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    adapters::{self, AdapterInfo},
    capture::Target,
    diagnostics,
    framegen::{EngineInstallation, Held, PacerOptions, Request, Runtime, Stream, Warm},
    gpu_frames::{FramePool, GpuFrame},
    gpu_outputs::{Outputs, Waiter, output_cap, queue_capacity},
    pacing::{Playback, host_ms},
    preferences::{Content, Generation, GpuPriority, OutputRate},
    present,
    recording::{Moment, Recorder},
    zones::Observer,
};

pub(crate) static GENERATION: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(crate) fn preload(engine: &EngineInstallation) -> anyhow::Result<()> {
    let started = Instant::now();
    let _gpu = GENERATION.lock();
    let fresh = !Runtime::is_loaded(&engine.root);
    Runtime::shared(&engine.root)?;
    if fresh {
        diagnostics::event(
            "info",
            "engine.loaded",
            None,
            format!(
                "FlyHigh {} in {:.0} ms",
                engine.version,
                started.elapsed().as_secs_f64() * 1e3
            ),
        );
    }
    Ok(())
}

/// Capture and generation picked different adapters: sharing may
/// still work, but the driver can route frames through system memory.
const DIFFERENT_GPU_WARNING: &str =
    "capture and generation are on different GPUs; frames may go through system memory";
/// Sharing actually failed and frames go through system memory now.
const HDR_WARNING: &str = "this display is in HDR; the picture will be SDR";
const THROUGH_MEMORY_WARNING: &str = "could not share frames with the GPU; using system memory \
                                      (slower) — check Settings > Engine GPU";

const INCOMING: usize = 2;

const GAME_FRAMES: (usize, usize) = (5, 12);
const VIDEO_FRAMES: (usize, usize) = (6, 24);

struct Incoming {
    picture: Picture,
    release: Instant,
    pts: Instant,
}

#[derive(Clone)]
pub(crate) struct Picture {
    pub(crate) sequence: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) arrived: Instant,
    pub(crate) pixels: Pixels,
    pub(crate) held: Option<Held>,
}

#[derive(Clone)]
pub(crate) enum Pixels {
    Cpu(Arc<[u8]>),
    Gpu(Arc<GpuFrame>),
}

impl Pixels {
    pub(crate) fn key(&self) -> (usize, u64) {
        match self {
            Self::Cpu(bytes) => (bytes.as_ptr() as usize, 0),
            Self::Gpu(frame) => (Arc::as_ptr(frame) as usize, frame.id),
        }
    }

    pub(crate) fn bytes(&self) -> anyhow::Result<Arc<[u8]>> {
        match self {
            Self::Cpu(bytes) => Ok(bytes.clone()),
            Self::Gpu(frame) => frame.read(),
        }
    }
}

const RATE_WINDOW: Duration = Duration::from_secs(2);
const HUD_INTERVALS: usize = 96;
const LATENCY_SAMPLES: usize = 8192;
const NO_PICTURE: Duration = Duration::from_secs(3);
const OVERLOADED: f32 = 0.95;
const OVERLOADED_FOR: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Rate(VecDeque<Instant>);

impl Rate {
    fn record(&mut self, now: Instant) {
        while self
            .0
            .front()
            .is_some_and(|time| now.duration_since(*time) > RATE_WINDOW)
        {
            self.0.pop_front();
        }
        self.0.push_back(now);
    }

    fn gaps(&self, now: Instant) -> Option<(Duration, Duration)> {
        let mut gaps: Vec<_> = self
            .0
            .iter()
            .zip(self.0.iter().skip(1))
            .filter(|(previous, _)| now.saturating_duration_since(**previous) <= RATE_WINDOW)
            .map(|(previous, current)| current.duration_since(*previous))
            .collect();
        gaps.sort_unstable();
        let longest = *gaps.last()?;
        let p95 = gaps[((gaps.len() - 1) * 95).div_ceil(100)];
        Some((p95, longest))
    }

    fn per_second(&self, now: Instant) -> f64 {
        self.0
            .iter()
            .rev()
            .take_while(|time| now.saturating_duration_since(**time) <= RATE_WINDOW)
            .count() as f64
            / RATE_WINDOW.as_secs_f64()
    }
}

#[derive(Default, Clone, Copy)]
struct Smoothed(Option<f64>);

impl Smoothed {
    fn record(&mut self, value: Duration) {
        let ms = value.as_secs_f64() * 1000.0;
        self.0 = Some(self.0.map_or(ms, |average| average + (ms - average) * 0.1));
    }

    fn ms(self) -> f64 {
        self.0.unwrap_or_default()
    }
}

const RING: usize = 1024;

/// The last RING samples of one latency, for p95/p99. Push is O(1)
/// and allocation-free, so it can run under the state lock on the
/// present path; percentiles sort a copy after the lock is dropped.
#[derive(Clone)]
struct Ring {
    samples: [f32; RING],
    next: usize,
    filled: usize,
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            samples: [0.0; RING],
            next: 0,
            filled: 0,
        }
    }
}

impl Ring {
    fn push(&mut self, ms: f32) {
        self.samples[self.next] = ms;
        self.next = (self.next + 1) % RING;
        self.filled = (self.filled + 1).min(RING);
    }

    /// (p95, p99) in ms, or None before the first sample. Takes the
    /// ring by value (a 4 KiB copy made under the lock) so the sort
    /// happens with no lock held.
    fn tail(self) -> Option<(f64, f64)> {
        let mut sorted = self.samples;
        let filled = &mut sorted[..self.filled];
        if filled.is_empty() {
            return None;
        }
        filled.sort_by(f32::total_cmp);
        let at =
            |share: f32| f64::from(filled[((filled.len() - 1) as f32 * share).round() as usize]);
        Some((at(0.95), at(0.99)))
    }
}

#[derive(Default)]
struct Metrics {
    source: Rate,
    copied: Rate,
    distinct: Rate,
    render_size: Option<(u32, u32)>,
    network: Option<(u32, u32)>,
    model: &'static str,
    rendered: Rate,
    synthesized: Rate,
    completed: Rate,
    pairs: Rate,
    pair: Duration,
    copy: Duration,
    synthesis: Duration,
    draw: Duration,
    age: Smoothed,
    display: Smoothed,
    age_ring: Ring,
    display_ring: Ring,
    latency: [VecDeque<f32>; 2],
    screen: [u64; 3],
    polled: u64,
    busy: u64,
    hold: Smoothed,
    late: u64,
    warped: Rate,
    warp: Smoothed,
    warp_recent: VecDeque<f64>,
    warp_lead: Option<Duration>,
    warp_lead_age: usize,
    warp_started: Option<Instant>,
    camera: Smoothed,
    warp_missed: u64,
    calibration: Option<WarpCalibration>,
}

#[derive(Default)]
pub(crate) struct HudMetrics {
    pub status: &'static str,
    pub input: f64,
    pub unique: f64,
    pub generated: f64,
    pub drawn: f64,
    pub copy_ms: f64,
    pub network: Option<(u32, u32)>,
    pub model: &'static str,
    pub generation: Generation,
    pub content: Content,
    pub intervals: Vec<f32>,
    pub age_ms: f64,
    pub display_ms: f64,
    /// (p95, p99) of the age and display-lag rings, when sampled.
    pub age_tail_ms: Option<(f64, f64)>,
    pub display_tail_ms: Option<(f64, f64)>,
    pub gaps_ms: Option<(f64, f64)>,
    pub extent: Option<(u32, u32)>,
    pub late: u64,
    pub busy: u64,
    pub warp: Option<WarpHud>,
    pub recorded: Option<Duration>,
}

pub(crate) struct WarpHud {
    pub calibration: Option<WarpCalibration>,
    pub warped: f64,
    pub camera_ms: f64,
    pub missed: u64,
}

#[derive(Default)]
struct State {
    metrics: Metrics,
    latest: Option<Picture>,
    incoming: VecDeque<Incoming>,
    dropped: u32,
    cadence: Option<crate::cadence::Cadence>,
    playback: Option<Playback>,
    anchor: Option<Instant>,
    pacing: Generation,
    game: bool,
    warp_only: bool,
    pushed: Option<Picture>,
    // Frame sequence for the recording; its own counter, so
    // clearing latest on rebuild does not restart the numbering.
    sequence: u64,
    generated: u64,
    error: Option<String>,
}

impl State {
    fn status(&self) -> &'static str {
        if self.error.is_some() {
            "Native / engine error"
        } else if self.warp_only {
            "Warp only"
        } else {
            self.playback
                .as_ref()
                .map_or("Loading FlyHigh", Playback::status)
        }
    }
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) zones: Option<Observer>,
    pub(crate) frame_pool: FramePool,
    stopped: AtomicBool,
    id: u64,
    generation: Mutex<Generation>,
    rebuild: AtomicBool,
    pub(crate) refresh_hz: AtomicU32,
    trace_folder: Option<std::path::PathBuf>,
    recorder: Option<Arc<Recorder>>,
    target: Option<Target>,
    plays_video: bool,
    started: Option<Instant>,
    overloaded_since: Mutex<Option<Instant>>,
    state: Mutex<State>,
    work: Condvar,
    side: Mutex<Side>,
    warp_failed: AtomicBool,
    pub(crate) generated_signal: Signal,
    polling: AtomicBool,
    runtime: std::sync::OnceLock<Arc<Runtime>>,
    crosshair: Mutex<Option<crate::crosshair::Shape>>,
    crosshair_changed: AtomicBool,
    through_memory: AtomicBool,
    /// The engine GPU selector this session was started with
    /// (`Preferences.gpu`; `None` is Automatic).
    engine_gpu: Option<String>,
    capture_adapter: Mutex<Option<AdapterInfo>>,
    capture_adapter_noted: AtomicBool,
    capture_adapter_unknown_logged: AtomicBool,
    /// Bumped every time a stream is dropped or released; a warp
    /// that was waiting on its fence across the drop discards its
    /// result instead of presenting a frame of the old stream.
    stream_generation: AtomicU64,
    /// Capture and the chosen engine GPU are different adapters, as
    /// far as the selector resolves; remembered so the soft warning
    /// comes back when a harder one clears.
    adapter_mismatch: AtomicBool,
    warning: Mutex<Option<String>>,
    hdr: AtomicBool,
    /// Desired output-pool cap, updated on live pacing changes and
    /// rebuilds; the worker and warp apply it to the pool they hold.
    /// Zero until the first stream sizes it.
    pool_cap: AtomicUsize,
    pool_len: AtomicUsize,
    pool_peak: AtomicUsize,
    pool_cap_hits: AtomicU64,
    pool_downloads: AtomicU64,
    /// The last pacer report and when it was read. The report FFI
    /// call runs under the state lock (the pacer lives there), and
    /// HUD, UI, recording and the present log all ask for it; the
    /// cache coalesces them to one real call per TTL. Its own mutex
    /// is the single-flight: whoever refreshes holds it, everyone
    /// else waits and then reads the fresh copy. Lock order is
    /// cache before state, never the reverse.
    pacer_cache: Mutex<Option<(Instant, Arc<str>)>>,
    /// Bumped after a new playback is installed; a report read that
    /// started before the bump must not cache the old pacer's
    /// report over the new one's.
    pacer_generation: AtomicU64,
}

const PACER_REPORT_TTL: Duration = Duration::from_millis(150);

pub(crate) struct Signal(isize);

impl Default for Signal {
    fn default() -> Self {
        use windows::Win32::System::Threading::CreateEventW;
        let event = unsafe { CreateEventW(None, false, false, None) };
        Self(event.map_or(0, |event| event.0 as isize))
    }
}

impl Signal {
    pub(crate) fn set(&self) {
        if self.0 != 0 {
            unsafe {
                let _ = windows::Win32::System::Threading::SetEvent(self.handle());
            }
        }
    }

    pub(crate) fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as _)
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.handle());
            }
        }
    }
}

#[derive(Default)]
struct Side {
    stream: Option<Stream>,
    imported: HashMap<u64, u32>,
    no_import: bool,
    outputs: Option<Outputs>,
    /// `None` until the first drain: an empty hub also reports
    /// cursor 0, and that must not make the first real batch
    /// after startup look like stale backlog to discard.
    mouse_read: Option<u64>,
    captured: Option<bool>,
}

impl Side {
    fn feed_mouse(&mut self, target: Target) -> anyhow::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(());
        };
        let fresh = self.mouse_read.is_none();
        let (motion, read) = crate::mouse::since(self.mouse_read.unwrap_or(0));
        self.mouse_read = Some(read);
        // A fresh Side (session start, every rebuild/resize) has
        // never read: replaying the whole 3 s hub buffer into the new
        // stream is thousands of FFI calls under GENERATION+side and
        // poisons calibration with stale motion. Start from now.
        // Motion older than a frame or two is a pause's backlog
        // (alt-tab, a stalled game): feeding seconds of desktop
        // mouse into the stream poisons calibration and costs
        // thousands of FFI calls under the locks.
        let recent = Instant::now()
            .checked_sub(Duration::from_millis(100))
            .unwrap_or_else(Instant::now);
        let motion = if fresh {
            Vec::new()
        } else {
            motion.into_iter().filter(|m| m.at >= recent).collect()
        };
        for motion in motion {
            stream.mouse(
                host_ms(motion.at),
                f64::from(motion.dx),
                f64::from(motion.dy),
            )?;
        }
        let captured = crate::mouse::captured(target);
        if self.captured != Some(captured) {
            stream.set_mouse_captured(captured)?;
            self.captured = Some(captured);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) static WARP_SAMPLES: Mutex<Option<Vec<(Instant, Pixels)>>> = Mutex::new(None);
#[cfg(test)]
const WARP_SAMPLE_EVERY: u64 = 23;
#[cfg(test)]
const WARP_SAMPLES_MAX: usize = 30;

#[cfg(test)]
fn tests_warp_sample(mouse_read: Instant, pixels: &Pixels) {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut samples = WARP_SAMPLES.lock().unwrap();
    if let Some(samples) = samples.as_mut()
        && samples.len() < WARP_SAMPLES_MAX
        && COUNT
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(WARP_SAMPLE_EVERY)
    {
        samples.push((mouse_read, pixels.clone()));
    }
}

const WARP_WAIT: Duration = Duration::from_micros(500);
const WARP_LEAD_MAX: Duration = Duration::from_millis(6);
const WARP_RECENT: usize = 120;
const WARP_LEAD_EVERY: usize = 16;
const WARP_MARGIN_MS: f64 = 0.25;

#[derive(Clone, Copy, Default, Debug, serde::Deserialize)]
#[serde(default)]
pub(crate) struct WarpCalibration {
    pub on: bool,
    pub captured: bool,
    pub r: f64,
    pub lag_ms: f64,
}

fn content_of(generation: &Generation, plays_video: bool) -> Content {
    match generation.content {
        Content::Auto if plays_video => Content::Video,
        Content::Auto => Content::Game,
        content => content,
    }
}

impl Shared {
    fn generation(&self) -> Generation {
        *self.generation.lock().unwrap()
    }

    /// The capture device's adapter, noted once a session however
    /// many attempts starting capture took. An explicitly chosen
    /// engine GPU on another adapter earns the soft warning here,
    /// before any frame has had to prove it the slow way.
    pub(crate) fn note_capture_adapter(&self, adapter: Option<AdapterInfo>) {
        // Latch only on a real adapter: a failed lookup must not
        // silence a later attempt that succeeds.
        let Some(adapter) = adapter else {
            if !self
                .capture_adapter_unknown_logged
                .swap(true, Ordering::AcqRel)
            {
                self.log(
                    "warn",
                    "capture.adapter",
                    "unknown: the capture device has no DXGI adapter",
                );
            }
            return;
        };
        if self.capture_adapter_noted.swap(true, Ordering::AcqRel) {
            return;
        }
        self.log(
            "info",
            "capture.adapter",
            format!("{} ({}; {})", adapter.name, adapter.selector, adapter.luid),
        );
        let mismatch = self.engine_gpu.as_deref().is_some_and(|selector| {
            adapters::on_different_gpu(Some(selector), &adapter.luid, &adapters::list())
        });
        self.adapter_mismatch.store(mismatch, Ordering::Relaxed);
        *self.capture_adapter.lock().unwrap() = Some(adapter);
        if mismatch {
            self.log(
                "warn",
                "capture.adapter_mismatch",
                format!(
                    "engine GPU {} is not the capture adapter",
                    self.engine_gpu.as_deref().unwrap_or_default()
                ),
            );
            let mut warning = self.warning.lock().unwrap();
            if warning.is_none() {
                *warning = Some(DIFFERENT_GPU_WARNING.into());
            }
        }
    }

    pub(crate) fn capture_adapter(&self) -> Option<AdapterInfo> {
        self.capture_adapter.lock().unwrap().clone()
    }

    pub(crate) fn warning(&self) -> Option<String> {
        // Priority: through-memory and different-GPU warnings live
        // in the slot; HDR is the fallback, so it never blocks or
        // is lost behind them.
        self.warning
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.hdr.load(Ordering::Relaxed).then(|| HDR_WARNING.into()))
    }

    pub(crate) fn stream_generation(&self) -> u64 {
        self.stream_generation.load(Ordering::Acquire)
    }

    /// Sharing with the GPU failed and frames go through system
    /// memory: the hard warning replaces the soft one.
    fn warn_through_memory(&self) {
        *self.warning.lock().unwrap() = Some(THROUGH_MEMORY_WARNING.into());
    }

    /// Sharing works again (a rebuild retried it): drop the hard
    /// warning, keeping the soft one while the adapters still differ.
    fn clear_through_memory_warning(&self) {
        let mut warning = self.warning.lock().unwrap();
        if warning.as_deref() == Some(THROUGH_MEMORY_WARNING) {
            *warning = self
                .adapter_mismatch
                .load(Ordering::Relaxed)
                .then(|| DIFFERENT_GPU_WARNING.into());
        }
    }

    fn new_playback(&self, runtime: &Arc<Runtime>) -> anyhow::Result<()> {
        let content = self.content();
        let generation = self.generation();
        let mut state = self.state.lock().unwrap();
        let polling = self.polling.load(Ordering::Relaxed);
        let options = pacer_options(
            runtime.pacer_defaults()?,
            &state.pacing,
            content,
            polling,
            self.refresh_hz.load(Ordering::Relaxed),
        );
        let mut pacer = crate::framegen::Pacer::new(runtime.clone(), &options)?;
        if self.trace_folder.is_some() {
            pacer.record("FlyHighScaling")?;
        }
        let mut playback = Playback::new(pacer, content != Content::Game);
        playback.recorder = self.recorder.clone();
        state.game = content == Content::Game;
        state.playback = Some(playback);
        state.cadence = (generation.even_pacing && content == Content::Game).then(Default::default);
        drop(state);
        // A new pacer must not be described by the old one's report.
        // Bump and clear only after the install, and never under the
        // state lock (lock order is cache before state): a report
        // read in flight across the swap sees the generation change
        // and does not cache, and anything it cached before the bump
        // is cleared here.
        self.pacer_generation.fetch_add(1, Ordering::AcqRel);
        *self.pacer_cache.lock().unwrap() = None;
        Ok(())
    }

    fn content(&self) -> Content {
        content_of(&self.generation(), self.plays_video)
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub(crate) fn stop(&self) {
        let state = self.state.lock().unwrap();
        let first = !self.stopped.swap(true, Ordering::AcqRel);
        self.work.notify_all();
        if first
            && let Some(folder) = &self.trace_folder
            && let Some(playback) = &state.playback
        {
            let trace = playback.pacer_trace();
            drop(state);
            self.save_pacer_trace(folder, &trace);
        }
    }

    fn save_pacer_trace(&self, folder: &std::path::Path, trace: &str) {
        let path = folder.join(format!("pacer-trace-{}.json", self.id));
        match std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, trace)) {
            Ok(()) => self.log("info", "pacer.trace_saved", path.display().to_string()),
            Err(error) => self.log("warn", "pacer.trace_failed", error.to_string()),
        }
    }

    pub(crate) fn render_size(&self, size: (u32, u32)) -> (u32, u32) {
        let generation = self.generation();
        if generation.render_scale == 0 && self.through_memory.load(Ordering::Relaxed) {
            let percent = crate::gpu_cost::auto_scale_now().min(50);
            return Generation {
                render_scale: percent,
                ..generation
            }
            .render_size(size);
        }
        generation.render_size(size)
    }

    pub(crate) fn capture_arrival(&self, now: Instant) {
        self.state.lock().unwrap().metrics.source.record(now);
    }

    pub(crate) fn readback_completed(&self, arrived: Instant) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.metrics.copied.record(now);
        state.metrics.copy = now.saturating_duration_since(arrived);
    }

    pub(crate) fn displayed(&self, lag: Duration) {
        let mut state = self.state.lock().unwrap();
        state.metrics.display.record(lag);
        state.metrics.display_ring.push(lag.as_secs_f32() * 1000.);
        drop(state);
        if let Some(recorder) = &self.recorder {
            recorder.displayed(lag);
        }
    }

    pub(crate) fn shown_by(&self, way: usize) {
        if let Some(recorder) = &self.recorder {
            recorder.shown_by(way);
        }
        if let Some(count) = self.state.lock().unwrap().metrics.screen.get_mut(way) {
            *count += 1;
        }
    }

    fn warp_wanted(&self) -> bool {
        self.generation().camera_warp
            && !self.warp_failed.load(Ordering::Acquire)
            && self
                .state
                .lock()
                .unwrap()
                .metrics
                .calibration
                .is_some_and(|calibration| calibration.on)
            && self.target.is_some_and(crate::mouse::captured)
    }

    pub(crate) fn warp(&self, frame: &Picture) -> Option<Picture> {
        if !self.warp_wanted() {
            return None;
        }
        let target = self.target?;
        let stream_generation = self.stream_generation.load(Ordering::Acquire);
        let started = Instant::now();
        let Some(gpu) = GENERATION.try_lock_for(WARP_WAIT) else {
            self.state.lock().unwrap().metrics.warp_missed += 1;
            return None;
        };
        let mut mouse_read = started;
        // Submit under GENERATION+side, wait after both are dropped:
        // the fence wait used to hold GENERATION for the whole warp GPU
        // time, stalling the worker's pair/mid submits behind it. The
        // present thread still waits before drawing, so warp_lead keeps
        // measuring submit-to-ready and the vblank lead stays honest;
        // only the worker is unblocked. Submissions stay ordered on the
        // engine queue (one fence, increasing marks), and the output
        // texture's Arc is held across the wait, so the pool cannot
        // hand it to a mid meanwhile.
        let turned = (|| -> anyhow::Result<Option<(Pixels, Arc<Waiter>, u64)>> {
            let mut side = self.side.lock().unwrap();
            let side = &mut *side;
            let held = match (frame.held, &frame.pixels) {
                (Some(held), _) => held,
                (None, Pixels::Gpu(captured)) => match side.imported.get(&captured.id) {
                    Some(&slot) => Held::Input {
                        slot,
                        pts_ms: host_ms(frame.arrived),
                    },
                    None => return Ok(None),
                },
                (None, Pixels::Cpu(_)) => return Ok(None),
            };
            // Take the output first and drain the mouse last, right before
            // warp_into, so the motion the warp sees is as fresh as
            // possible. Events not drained here stay in the hub with their
            // timestamps and are fed by the next warp or source frame.
            let taken = match (side.stream.as_mut(), side.outputs.as_mut()) {
                (Some(stream), Some(outputs)) => {
                    self.apply_pool_cap(outputs);
                    let taken = outputs.take(stream)?;
                    self.note_pool(outputs);
                    taken
                }
                _ => return Ok(None),
            };
            let Some((out, texture)) = taken else {
                return Ok(None);
            };
            side.feed_mouse(target)?;
            mouse_read = Instant::now();
            if !side
                .stream
                .as_mut()
                .unwrap()
                .warp_into(held, host_ms(mouse_read), out)?
            {
                return Ok(None);
            }
            let (waiter, mark) = side.outputs.as_mut().unwrap().finish_warp()?;
            Ok(Some((Pixels::Gpu(texture), waiter, mark)))
        })();
        drop(gpu);
        let turned = turned.and_then(|turned| match turned {
            // Bounded: a hung fence must not park the present
            // thread for the generic 1 s wait, and a timeout is a
            // missed warp, not a latched warp failure. The texture
            // Arc drops here; the pool may reuse it only once its
            // strong count allows, and the queued warp write is
            // ordered before any later submit on the same queue.
            Some((pixels, waiter, mark)) => match waiter.wait_for(mark, Duration::from_millis(8)) {
                Ok(true) => {
                    #[cfg(test)]
                    tests_warp_sample(mouse_read, &pixels);
                    Ok(Some(pixels))
                }
                Ok(false) => {
                    self.state.lock().unwrap().metrics.warp_missed += 1;
                    Ok(None)
                }
                Err(error) => Err(error),
            },
            None => Ok(None),
        });
        // The stream was dropped or rebuilt while the warp fence was
        // in flight: the result belongs to the old stream, so drop
        // it and present unwarped, as for a missed warp.
        let turned = match turned {
            Ok(Some(_)) if self.stream_generation.load(Ordering::Acquire) != stream_generation => {
                self.state.lock().unwrap().metrics.warp_missed += 1;
                Ok(None)
            }
            turned => turned,
        };
        match turned {
            Ok(Some(pixels)) => {
                let took = started.elapsed();
                let mut state = self.state.lock().unwrap();
                let metrics = &mut state.metrics;
                metrics.warped.record(Instant::now());
                metrics.warp.record(took);
                metrics.warp_recent.push_back(took.as_secs_f64() * 1000.0);
                if metrics.warp_recent.len() > WARP_RECENT {
                    metrics.warp_recent.pop_front();
                }
                metrics.warp_lead_age += 1;
                metrics.warp_started = Some(mouse_read);
                drop(state);
                crate::warp_dump::offer(frame, &pixels);
                Some(Picture {
                    pixels,
                    held: None,
                    ..frame.clone()
                })
            }
            Ok(None) => None,
            Err(error) => {
                if !self.warp_failed.swap(true, Ordering::AcqRel) {
                    self.log("warn", "warp.failed", format!("{error:#}"));
                }
                None
            }
        }
    }

    pub(crate) fn uncapped_tick(&self) -> Option<Duration> {
        let pacing = self.state.lock().unwrap().pacing;
        match pacing.rate {
            OutputRate::Auto | OutputRate::Multiplier => Some(Duration::from_millis(1)),
            OutputRate::Fps => Some(Duration::from_secs_f64(1. / f64::from(pacing.fps.max(30)))),
            OutputRate::Display | OutputRate::Warp => None,
        }
    }

    pub(crate) fn warp_lead(&self) -> Duration {
        let mut state = self.state.lock().unwrap();
        let metrics = &mut state.metrics;
        if metrics.warped.per_second(Instant::now()) <= 0.0 || metrics.warp_recent.is_empty() {
            return Duration::ZERO;
        }
        // Cache the p95: recomputing it allocated and sorted on every
        // present, while a new warp sample lands almost every frame too.
        // Refreshing every WARP_LEAD_EVERY samples keeps the lead current
        // to within a few frames at a fraction of the cost.
        if metrics.warp_lead.is_none() || metrics.warp_lead_age >= WARP_LEAD_EVERY {
            let mut recent: Vec<f64> = metrics.warp_recent.iter().copied().collect();
            recent.sort_by(f64::total_cmp);
            let p95 = recent[(recent.len() * 95 / 100).min(recent.len() - 1)];
            metrics.warp_lead =
                Some(Duration::from_secs_f64((p95 + WARP_MARGIN_MS) / 1000.0).min(WARP_LEAD_MAX));
            metrics.warp_lead_age = 0;
        }
        metrics.warp_lead.unwrap_or_default()
    }

    pub(crate) fn capture_busy(&self) {
        let mut state = self.state.lock().unwrap();
        state.dropped += 1;
        state.metrics.busy += 1;
        self.work.notify_all();
    }

    pub(crate) fn protects_crosshair(&self) -> bool {
        self.generation().protect_crosshair && self.content() == Content::Game
    }

    pub(crate) fn crosshair_found(&self, shape: crate::crosshair::Shape) {
        self.log("info", "crosshair.found", shape.describe());
        *self.crosshair.lock().unwrap() = Some(shape);
        self.crosshair_changed.store(true, Ordering::Release);
    }

    fn mask_crosshair(&self, stream: &Stream) -> anyhow::Result<()> {
        let mask = (self.crosshair.lock().unwrap().as_ref())
            .filter(|shape| shape.frame() == stream.size)
            .map(|shape| shape.mask());
        match mask {
            Some(mask) if self.protects_crosshair() => stream.write_mask(&mask),
            _ => Ok(()),
        }
    }

    pub(crate) fn frames_wanted(&self) {
        let _state = self.state.lock().unwrap();
        self.work.notify_all();
    }

    /// Returns the sequence assigned to the frame, for the recording.
    pub(crate) fn capture(&self, width: u32, height: u32, arrived: Instant, pixels: Pixels) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.metrics.distinct.record(Instant::now());
        state.sequence += 1;
        let sequence = state.sequence;
        let picture = Picture {
            sequence,
            width,
            height,
            arrived,
            pixels,
            held: None,
        };
        // Games: latest frame wins. A depth-2 FIFO under overload makes
        // every frame exactly one source interval staler, forever; video
        // keeps the queue for an even pace.
        let capacity = if state.game { 1 } else { INCOMING };
        while state.incoming.len() >= capacity {
            state.incoming.pop_front();
            state.dropped += 1;
            state.metrics.busy += 1;
        }
        let hold = match state.cadence.as_mut() {
            Some(cadence) => {
                let hold = Duration::from_secs_f64(cadence.hold(host_ms(arrived)) / 1000.0);
                state.metrics.hold.record(hold);
                hold
            }
            None => Duration::ZERO,
        };
        state.incoming.push_back(Incoming {
            picture: picture.clone(),
            // From arrival, not from the end of the capture
            // callback: the callback's own time (dedup Map included)
            // is not extra hold the cadence asked for.
            release: arrived + hold,
            pts: arrived + hold,
        });
        state.latest = Some(picture);
        drop(state);
        self.work.notify_all();
        // Wake a polling present now, not only after the next generated
        // answer: the new source frame may already be showable.
        self.generated_signal.set();
        sequence
    }

    pub(crate) fn output(&self, now: Instant, preview: bool) -> Option<(Picture, bool)> {
        let mut state = self.state.lock().unwrap();
        if state.error.is_some() {
            return preview.then(|| state.latest.clone().map(|frame| (frame, false)))?;
        }
        if state.warp_only {
            return state
                .pushed
                .clone()
                .or_else(|| state.latest.clone())
                .map(|frame| (frame, false));
        }
        let Some(playback) = state.playback.as_mut() else {
            return preview.then(|| state.latest.clone().map(|frame| (frame, false)))?;
        };
        let shown = playback.tick(now);
        let (fallback, requested) = (playback.last.fallback != 0, playback.has_requests());
        let anchor = playback.anchor.take();
        state.anchor = anchor;
        match shown {
            Ok(shown) => {
                if fallback {
                    state.metrics.late += 1;
                }
                if requested {
                    self.work.notify_all();
                }
                shown
            }
            Err(error) => {
                drop(state);
                self.fail("pacer.failed", format!("{error:#}"));
                None
            }
        }
    }

    pub(crate) fn poll(&self, now: Instant) -> Option<(Picture, bool)> {
        let mut state = self.state.lock().unwrap();
        if state.error.is_some() || state.warp_only {
            return None;
        }
        let playback = state.playback.as_mut()?;
        let shown = playback.poll(now);
        let anchor = playback.anchor.take();
        let (fallback, requested) = (playback.last.fallback != 0, playback.has_requests());
        if requested {
            self.work.notify_all();
        }
        match shown {
            Ok(Some(shown)) => {
                state.anchor = anchor;
                state.metrics.polled += 1;
                if fallback {
                    state.metrics.late += 1;
                }
                Some(shown)
            }
            Ok(None) => None,
            Err(error) => {
                drop(state);
                self.fail("pacer.failed", format!("{error:#}"));
                None
            }
        }
    }

    pub(crate) fn set_polling(&self, polling: bool) {
        if self.polling.swap(polling, Ordering::Relaxed) == polling {
            return;
        }
        self.apply_pacer_options();
    }

    /// The display's refresh changed under a live session (the game
    /// moved monitors, or the mode switched): ceiling, queue and
    /// pool were sized for the old refresh and stay wrong until
    /// something reapplies them.
    pub(crate) fn refresh_changed(&self, hz: u32) {
        self.refresh_hz.store(hz, Ordering::Relaxed);
        let content = self.content();
        let generation = self.state.lock().unwrap().pacing;
        self.pool_cap
            .store(output_cap(&generation, content, hz), Ordering::Relaxed);
        self.apply_pacer_options();
    }

    fn apply_pacer_options(&self) {
        let content = self.content();
        let polling = self.polling.load(Ordering::Relaxed);
        let mut state = self.state.lock().unwrap();
        let pacing = state.pacing;
        let Some(playback) = state.playback.as_mut() else {
            return;
        };
        let options = pacer_options(
            playback.pacer_options(),
            &pacing,
            content,
            polling,
            self.refresh_hz.load(Ordering::Relaxed),
        );
        let result = playback.set_pacer_options(Instant::now(), &options);
        drop(state);
        match result {
            Ok(()) => self.log(
                "info",
                "pacer.polling",
                format!("{polling}; spread {}", options.spread),
            ),
            Err(error) => self.log("warn", "pacer.options_failed", format!("{error:#}")),
        }
    }

    pub(crate) fn next_due(&self) -> Option<Instant> {
        self.state
            .lock()
            .unwrap()
            .playback
            .as_ref()
            .and_then(Playback::next_due)
    }

    pub(crate) fn presented(
        &self,
        generated: bool,
        fresh: bool,
        captured: Instant,
        started: Instant,
        sequence: u64,
    ) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.metrics.rendered.record(now);
        state.metrics.draw = now.saturating_duration_since(started);
        if fresh {
            let age = now.saturating_duration_since(captured);
            state.metrics.age.record(age);
            state.metrics.age_ring.push(age.as_secs_f32() * 1000.);
            if let Some(anchor) = state.anchor.take() {
                let samples = &mut state.metrics.latency[usize::from(generated)];
                if samples.len() >= LATENCY_SAMPLES {
                    samples.pop_front();
                }
                samples.push_back(now.saturating_duration_since(anchor).as_secs_f32() * 1000.);
            }
        }
        if let Some(read) = state.metrics.warp_started.take() {
            state
                .metrics
                .camera
                .record(now.saturating_duration_since(read));
        }
        if generated {
            state.metrics.synthesized.record(now);
            state.generated += 1;
        }
        let draw = state.metrics.draw;
        let mut tick = crate::framegen::Tick::default();
        if let Some(playback) = state.playback.as_mut() {
            let _ = playback.present_cost(now, draw);
            tick = playback.last;
        }
        drop(state);
        if let Some(recorder) = &self.recorder {
            recorder.note(Moment::Shown {
                generated,
                fresh,
                factor: tick.factor,
                fallback: tick.fallback != 0,
                late_ms: tick.late_ms as f32,
                age_ms: now.saturating_duration_since(captured).as_secs_f32() * 1000.,
                draw_ms: draw.as_secs_f32() * 1000.,
                sequence,
            });
        }
    }

    pub(crate) fn failed(&self) -> bool {
        // Stopped without an error is dead too: sleep, lock or a
        // display change can close capture while the target stays
        // wanted, and reconcile must restart it, not admire it.
        // The only external stop is Drop, when the session is
        // already out of the map.
        self.stopped() || self.state.lock().unwrap().error.is_some()
    }

    pub(crate) fn playback_status(&self) -> &'static str {
        self.state.lock().unwrap().status()
    }

    pub(crate) fn pacer_report(&self) -> Option<Arc<str>> {
        let mut cache = self.pacer_cache.lock().unwrap();
        if let Some((at, report)) = &*cache
            && at.elapsed() < PACER_REPORT_TTL
        {
            return Some(report.clone());
        }
        let generation = self.pacer_generation.load(Ordering::Acquire);
        let report: Arc<str> = self
            .state
            .lock()
            .unwrap()
            .playback
            .as_mut()?
            .report()
            .into();
        // Cache only if no new playback was installed while the FFI
        // call ran; the report itself is still returned either way.
        if self.pacer_generation.load(Ordering::Acquire) == generation {
            *cache = Some((Instant::now(), report.clone()));
        }
        Some(report)
    }

    pub(crate) fn hud_metrics(&self) -> HudMetrics {
        self.hud_metrics_tails(true)
    }

    /// Without the ring percentiles: for callers that only need the
    /// shape of the HUD (its height) on the present thread, where
    /// sorting two rings per call does not belong.
    pub(crate) fn hud_metrics_light(&self) -> HudMetrics {
        self.hud_metrics_tails(false)
    }

    fn hud_metrics_tails(&self, tails: bool) -> HudMetrics {
        // The rings are copied under the lock; their percentiles sort
        // after it is dropped, never on the present path's lock.
        let (mut hud, age_ring, display_ring) = {
            let state = self.state.lock().unwrap();
            let m = &state.metrics;
            let now = Instant::now();
            let ms = |d: Duration| d.as_secs_f64() * 1000.;
            let intervals = m
                .rendered
                .0
                .iter()
                .zip(m.rendered.0.iter().skip(1))
                .map(|(previous, next)| ms(next.duration_since(*previous)) as f32)
                .rev()
                .take(HUD_INTERVALS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let hud = HudMetrics {
                status: state.status(),
                input: m.source.per_second(now),
                unique: m.distinct.per_second(now),
                generated: m.synthesized.per_second(now),
                drawn: m.rendered.per_second(now),
                copy_ms: ms(m.copy),
                network: m.network,
                model: m.model,
                generation: state.pacing,
                content: self.content(),
                intervals,
                age_ms: m.age.ms(),
                display_ms: m.display.ms(),
                gaps_ms: m.rendered.gaps(now).map(|(p, m)| (ms(p), ms(m))),
                extent: m.render_size,
                late: m.late,
                busy: m.busy,
                warp: self.generation().camera_warp.then(|| WarpHud {
                    calibration: m.calibration,
                    warped: m.warped.per_second(now),
                    camera_ms: m.camera.ms() + m.display.ms(),
                    missed: m.warp_missed,
                }),
                age_tail_ms: None,
                display_tail_ms: None,
                recorded: self.recorder.as_ref().map(|recorder| recorder.elapsed()),
            };
            (
                hud,
                tails.then(|| m.age_ring.clone()),
                tails.then(|| m.display_ring.clone()),
            )
        };
        hud.age_tail_ms = age_ring.and_then(Ring::tail);
        hud.display_tail_ms = display_ring.and_then(Ring::tail);
        hud
    }

    pub(crate) fn latency(&self) -> String {
        let (latency, display, screen, polled, age_ring, display_ring) = {
            let state = self.state.lock().unwrap();
            let metrics = &state.metrics;
            (
                metrics.latency.clone(),
                metrics.display.ms(),
                metrics.screen,
                metrics.polled,
                metrics.age_ring.clone(),
                metrics.display_ring.clone(),
            )
        };
        let tail = |name: &str, ring: Ring| match ring.tail() {
            Some((p95, p99)) => format!(" · {name} p95 {p95:.1} p99 {p99:.1} ms"),
            None => String::new(),
        };
        let tails = tail("age", age_ring) + &tail("display", display_ring);
        let kind = |name: &str, samples: &VecDeque<f32>| {
            if samples.is_empty() {
                return format!("{name} none");
            }
            let mut sorted: Vec<f32> = samples.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let at = |share: f32| sorted[((sorted.len() - 1) as f32 * share).round() as usize];
            let mean = sorted.iter().sum::<f32>() / sorted.len() as f32;
            format!(
                "{name} mean {mean:.1} p50 {:.1} p95 {:.1} max {:.1} ms ({})",
                at(0.5),
                at(0.95),
                at(1.),
                sorted.len()
            )
        };
        let [composed, plane, direct] = screen;
        format!(
            "To Present after arrival: {} · {} | Present to screen {:.1} ms \
             (composed {composed} · plane {plane} · direct {direct}) · polled {}{}",
            kind("source", &latency[0]),
            kind("in-between", &latency[1]),
            display,
            polled,
            tails
        )
    }

    pub(crate) fn diagnostics(&self) -> (String, String, String) {
        let state = self.state.lock().unwrap();
        let metrics = &state.metrics;
        let now = Instant::now();
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let mut cadence = metrics.rendered.gaps(now).map_or_else(
            || "Frame gaps: waiting".into(),
            |(p95, longest)| format!("Gaps p95 {:.1} ms · max {:.1} ms", ms(p95), ms(longest)),
        );
        if self.generation().camera_warp {
            cadence += &match metrics.calibration {
                Some(c) => format!(
                    " | Warp {:.0} FPS · {:.1} ms · camera {:.1} ms · busy {} · on={} captured={} r={:.2} lag={:.0} ms",
                    metrics.warped.per_second(now),
                    metrics.warp.ms(),
                    metrics.camera.ms() + metrics.display.ms(),
                    metrics.warp_missed,
                    c.on,
                    c.captured,
                    c.r,
                    c.lag_ms
                ),
                None => " | Warp: no mouse input yet".into(),
            };
        }
        let report = match state
            .playback
            .as_ref()
            .map(|playback| playback.report_timing())
        {
            Some((calls, mean, max)) if calls > 0 => {
                format!(" · Report {mean:.2}/{max:.2} ms ({calls})")
            }
            _ => String::new(),
        };
        let pool = match self.pool_cap.load(Ordering::Relaxed) {
            0 => String::new(),
            cap => {
                let mut pool = format!(
                    " · Pool {}/{cap} peak {}",
                    self.pool_len.load(Ordering::Relaxed),
                    self.pool_peak.load(Ordering::Relaxed)
                );
                let cap_hits = self.pool_cap_hits.load(Ordering::Relaxed);
                if cap_hits > 0 {
                    pool += &format!(" · Cap-hits {cap_hits}");
                }
                let downloads = self.pool_downloads.load(Ordering::Relaxed);
                if downloads > 0 {
                    pool += &format!(" · Downloads {downloads}");
                }
                pool
            }
        };
        (
            format!(
                "Input {:.1} · Unique {:.1} · Drawn {:.1} · Generated {:.1} FPS",
                metrics.source.per_second(now),
                metrics.distinct.per_second(now),
                metrics.rendered.per_second(now),
                metrics.synthesized.per_second(now)
            ),
            format!(
                "Copy {:.1} ms @ {:.0} FPS · FG {} / {:.1} ms · Draw {:.1} · Age {:.1} ms{} · Display {:.1} ms | Late {} · Busy {}{}{}{}",
                ms(metrics.copy),
                metrics.copied.per_second(now),
                metrics
                    .render_size
                    .map_or_else(|| "—".into(), |(w, h)| format!("{w}×{h}")),
                ms(metrics.synthesis),
                ms(metrics.draw),
                metrics.age.ms(),
                if state.cadence.is_some() {
                    format!(" · Hold {:.1}", metrics.hold.ms())
                } else {
                    String::new()
                },
                metrics.display.ms(),
                metrics.late,
                metrics.busy,
                match state
                    .playback
                    .as_ref()
                    .map_or(0, |playback| playback.missing)
                {
                    0 => String::new(),
                    missing => format!(" · Missing {missing}"),
                },
                pool,
                report
            ),
            cadence,
        )
    }

    pub(crate) fn log(&self, level: &str, event: &str, message: impl AsRef<str>) {
        diagnostics::event(level, event, Some(self.id), message);
    }

    fn note_pool(&self, outputs: &Outputs) {
        self.pool_len.store(outputs.len(), Ordering::Relaxed);
        self.pool_peak.store(outputs.peak(), Ordering::Relaxed);
        self.pool_cap_hits
            .store(outputs.cap_hits(), Ordering::Relaxed);
    }

    fn apply_pool_cap(&self, outputs: &mut Outputs) {
        let cap = self.pool_cap.load(Ordering::Relaxed);
        if cap > 0 && cap != outputs.cap() {
            outputs.set_cap(cap);
        }
    }

    fn overloaded(&self) -> Option<f32> {
        let load = crate::resources::latest().map_or(0., |sample| sample.gpu_all);
        let mut since = self.overloaded_since.lock().unwrap();
        if load < OVERLOADED {
            *since = None;
            return None;
        }
        let since = *since.get_or_insert_with(Instant::now);
        (since.elapsed() >= OVERLOADED_FOR).then_some(load)
    }

    pub(crate) fn live_cost(
        &self,
    ) -> Option<(
        crate::gpu_cost::Cost,
        f32,
        (u32, u32),
        crate::gpu_cost::Kind,
    )> {
        let report: serde_json::Value = serde_json::from_str(&self.pacer_report()?).ok()?;
        let ms = |key: &str| {
            report[key]
                .as_f64()
                .filter(|ms| *ms > 0.)
                .map(|ms| ms as f32)
        };
        let cost = crate::gpu_cost::Cost {
            pair_ms: ms("pair_cost_ms")?,
            mid_ms: ms("mid_cost_ms")?,
        };
        let size = self.state.lock().unwrap().metrics.render_size?;
        Some((
            cost,
            report["source_hz"].as_f64().unwrap_or(60.) as f32,
            size,
            self.generation().into(),
        ))
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn recorder(&self) -> Option<&Recorder> {
        self.recorder.as_deref()
    }

    pub(crate) fn target(&self) -> Option<Target> {
        self.target
    }

    fn fail(&self, stage: &str, error: impl ToString) {
        let message = error.to_string();
        self.log("error", stage, &message);
        self.state.lock().unwrap().error.get_or_insert(message);
    }

    fn release_stream(&self) {
        let _gpu = GENERATION.lock();
        self.stream_generation.fetch_add(1, Ordering::AcqRel);
        *self.side.lock().unwrap() = Side::default();
        // Applied under the arbitration lock (see gpu_priority::want):
        // applying after unlocking let a stale class land on top of
        // a newer session's.
        crate::gpu_priority::release(self.id, |class| {
            if let Some(runtime) = self.runtime.get() {
                let _ = runtime.set_gpu_priority(class == crate::gpu_priority::Class::Realtime);
            }
            let _ = crate::gpu_priority::set(class);
        });
    }

    fn set_gpu_priority(&self, runtime: &Arc<Runtime>) {
        let _ = self.runtime.set(runtime.clone());
        let generation = self.generation();
        let realtime = generation.warp_only()
            || match generation.gpu_priority {
                GpuPriority::Realtime => true,
                GpuPriority::High => false,
                GpuPriority::Auto => {
                    let mut auto = crate::gpu_priority::AUTO.lock().unwrap();
                    if crate::gpu_priority::slow_gpu() {
                        auto.hold_realtime();
                    }
                    auto.realtime()
                }
            };
        self.apply_gpu_priority(realtime, "");
    }

    fn apply_gpu_priority(&self, realtime: bool, why: &str) {
        use crate::gpu_priority::Class;
        // Both mechanisms, both directions, arbitrated across
        // sessions: the engine class used to latch realtime
        // forever, and one session ending dropped the process
        // class under another still running.
        // Both applies run under the arbitration lock, so a fast
        // toggle cannot land a stale class over a newer one;
        // logging stays outside it.
        let (class, engine, process) = crate::gpu_priority::want(
            self.id,
            if realtime {
                Class::Realtime
            } else {
                Class::High
            },
            |class| {
                let engine = self
                    .runtime
                    .get()
                    .map(|runtime| runtime.set_gpu_priority(class == Class::Realtime));
                (class, engine, crate::gpu_priority::set(class))
            },
        );
        if let Some(Err(error)) = engine {
            self.log("warn", "gpu.priority_failed", format!("FlyHigh: {error:#}"));
        }
        match process {
            Ok(()) => self.log("info", "gpu.priority", format!("{class:?}{why}")),
            Err(error) => self.log("warn", "gpu.priority_failed", format!("{class:?}: {error}")),
        }
    }

    pub(crate) fn adapt_gpu_priority(&self) {
        let generation = self.generation();
        if generation.gpu_priority != GpuPriority::Auto || generation.warp_only() {
            return;
        }
        if crate::gpu_priority::slow_gpu() {
            if crate::gpu_priority::AUTO.lock().unwrap().hold_realtime() {
                self.apply_gpu_priority(true, ", Auto: a slow GPU");
            }
            return;
        }
        let Some(sample) = crate::resources::latest() else {
            return;
        };
        let others = (sample.gpu_all - sample.gpu).max(0.);
        let changed = crate::gpu_priority::AUTO
            .lock()
            .unwrap()
            .update(others, Instant::now());
        if let Some(realtime) = changed {
            let why = format!(", Auto: other programs {:.0}% of the GPU", others * 100.);
            self.apply_gpu_priority(realtime, &why);
        }
    }

    fn interpolate(&self, engine: &EngineInstallation) -> anyhow::Result<()> {
        let runtime = {
            let _gpu = GENERATION.lock();
            Runtime::shared(&engine.root)?
        };
        self.log("info", "engine.ready", &runtime.info);
        self.set_gpu_priority(&runtime);
        if self.generation().warp_only() {
            self.state.lock().unwrap().warp_only = true;
        } else {
            self.new_playback(&runtime)?;
        }

        if self.generation().camera_warp
            && let Err(error) = crate::mouse::listen()
        {
            self.log("warn", "warp.no_mouse", format!("{error:#}"));
        }
        // One collector for the worker's whole life: it blocks on each
        // pair fence and stamps the cost when the fence actually lands,
        // so the worker neither waits nor guesses the cost at collect
        // time. It ends when the worker drops the sender. The job
        // channel is bounded and the worker only try_sends: if the
        // collector falls behind (a fence that will not land), stale
        // samples are dropped instead of queueing without bound
        // behind a wait that no longer describes the current pair.
        let (pair_tx, pair_jobs) = mpsc::sync_channel::<(Arc<Waiter>, u64, Instant, u64)>(4);
        let (pair_done, pair_rx) = mpsc::channel::<(u64, Duration)>();
        thread::spawn(move || {
            // The cost it stamps feeds pacing; waking late after the
            // fence lands would inflate every pair sample.
            let _mmcss = crate::mmcss::games();
            let mut wait_failed = 0_u64;
            while let Ok((waiter, mark, started, generation)) = pair_jobs.recv() {
                // Older than ~100 ms the sample describes a stall, not
                // the pair cost pacing wants, and waiting on it only
                // delays fresher jobs behind it.
                if started.elapsed() > Duration::from_millis(100) {
                    continue;
                }
                match waiter.wait(mark) {
                    Ok(()) => {
                        if pair_done.send((generation, started.elapsed())).is_err() {
                            break;
                        }
                    }
                    // Timed out (or the fence failed): the elapsed time
                    // is the wait, not the pair, so send no sample.
                    // Latched: the first failure and every hundredth,
                    // not one log line per pair while the fence is bad.
                    Err(error) => {
                        wait_failed += 1;
                        if wait_failed == 1 || wait_failed.is_multiple_of(100) {
                            diagnostics::event(
                                "warn",
                                "pair.wait_failed",
                                None,
                                format!("{error:#} ({wait_failed} so far)"),
                            );
                        }
                    }
                }
            }
        });
        let mut worker = Worker {
            shared: self,
            runtime,
            previous_slot: None,
            times: VecDeque::new(),
            held: VecDeque::new(),
            outputs_failed: false,
            outputs_failures: 0,
            outputs_retry_at: None,
            pair_wait_failed: 0,
            pool_exhausted_logged: false,
            calibration_read: Instant::now(),
            last_mid_done: None,
            pair_tx,
            pair_rx,
            pair_generation: 0,
        };
        while !self.stopped() {
            let (frame, requests, skipped) = {
                let mut state = self.state.lock().unwrap();
                let due = loop {
                    if self.stopped() {
                        return Ok(());
                    }
                    let now = Instant::now();
                    let release = state.incoming.front().map(|frame| frame.release);
                    let due = release.is_some_and(|at| at <= now) || state.incoming.len() > 1;
                    if due
                        || state.playback.as_ref().is_some_and(Playback::has_requests)
                        || self.frame_pool.asked()
                    {
                        break due;
                    }
                    state = match release {
                        Some(at) => {
                            self.work
                                .wait_timeout(state, (at - now).min(Duration::from_millis(1)))
                                .unwrap()
                                .0
                        }
                        None => self.work.wait(state).unwrap(),
                    };
                };
                let requests = state
                    .playback
                    .as_mut()
                    .map(Playback::take)
                    .unwrap_or_default();
                let frame = due.then(|| state.incoming.pop_front()).flatten();
                let skipped = if frame.is_some() {
                    std::mem::take(&mut state.dropped)
                } else {
                    0
                };
                (frame, requests, skipped)
            };
            worker.supply_frames()?;
            worker.serve(requests)?;
            if let Some(frame) = frame {
                worker.source(frame.picture, frame.pts, skipped)?;
            }
        }
        Ok(())
    }
}

struct Worker<'a> {
    shared: &'a Shared,
    runtime: Arc<Runtime>,
    previous_slot: Option<u32>,
    times: VecDeque<Instant>,
    held: VecDeque<Pixels>,
    outputs_failed: bool,
    /// Consecutive output-pool failures and when the next attempt is
    /// allowed: a pool that cannot be made is retried on rebuilds
    /// with backoff, not on every frame that drops the stream.
    outputs_failures: u32,
    outputs_retry_at: Option<Instant>,
    /// Worker-side pair.wait_failed lines, latched like the
    /// collector's: first and every hundredth.
    pair_wait_failed: u64,
    pool_exhausted_logged: bool,
    calibration_read: Instant,
    /// When the last mid fence of the latest batch landed: the pair
    /// queues behind those mids, so its cost clock starts there,
    /// not at push, or the mids are counted twice.
    last_mid_done: Option<Instant>,
    pair_tx: mpsc::SyncSender<(Arc<Waiter>, u64, Instant, u64)>,
    pair_rx: mpsc::Receiver<(u64, Duration)>,
    pair_generation: u64,
}

pub(crate) fn supported((width, height): (u32, u32)) -> bool {
    width >= 64 && height >= 64 && u64::from(width) * u64::from(height) <= 3840 * 2160
}

impl Worker<'_> {
    /// Pair costs arrive from the collector stamped at fence completion
    /// instead of blocking the worker (and the GENERATION lock, and warp)
    /// on every pair. Only the newest sample of the current stream is
    /// recorded: after a stall several land at once, and feeding the
    /// pacer the whole stale burst would skew it; samples from a dropped
    /// stream must not reach the new playback at all.
    fn collect_pair_costs(&mut self) -> anyhow::Result<()> {
        let mut latest = None;
        while let Ok((generation, cost)) = self.pair_rx.try_recv() {
            if generation == self.pair_generation {
                latest = Some(cost);
            }
        }
        match latest {
            Some(cost) => self.record_pair_cost(cost),
            None => Ok(()),
        }
    }

    fn note_pair_wait_failed(&mut self, message: &str) {
        self.pair_wait_failed += 1;
        if self.pair_wait_failed == 1 || self.pair_wait_failed.is_multiple_of(100) {
            self.shared.log(
                "warn",
                "pair.wait_failed",
                format!("{message} ({} so far)", self.pair_wait_failed),
            );
        }
    }

    fn record_pair_cost(&mut self, cost: Duration) -> anyhow::Result<()> {
        let mut state = self.shared.state.lock().unwrap();
        state.metrics.pair = cost;
        if let Some(playback) = state.playback.as_mut() {
            playback.pair_cost(Instant::now(), cost)?;
        }
        Ok(())
    }

    fn source(&mut self, frame: Picture, pts: Instant, skipped: u32) -> anyhow::Result<()> {
        self.collect_pair_costs()?;
        let size = (frame.width, frame.height);
        if !supported(size) {
            return Ok(());
        }
        if self.shared.rebuild.swap(false, Ordering::AcqRel) {
            self.rebuild(&frame)?;
        }
        let (slot, class) = {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            if side
                .stream
                .as_ref()
                .is_none_or(|stream| stream.size != size)
            {
                if matches!(frame.pixels, Pixels::Gpu(_)) {
                    return Ok(());
                }
                self.new_stream(&mut side, size, None, true)?;
            }
            if self.shared.crosshair_changed.swap(false, Ordering::AcqRel) {
                self.shared.mask_crosshair(side.stream.as_ref().unwrap())?;
            }
            let slot = self.input_slot(&mut side, &frame.pixels)?;
            if self.shared.generation().warp_only() {
                let report = self.push_for_warp(&mut side, slot, frame)?;
                // The stream report string is read under the locks;
                // parsing its JSON is not.
                drop(side);
                drop(_gpu);
                if let Some(report) = report {
                    let calibration = report.as_deref().and_then(calibration);
                    self.shared.state.lock().unwrap().metrics.calibration = calibration;
                }
                return Ok(());
            }
            let stream = side.stream.as_mut().unwrap();
            let class = match self.previous_slot {
                Some(previous) => stream.classify(previous, slot)?,
                None => None,
            };
            (slot, class)
        };

        let arrived = frame.arrived;
        let (id, requests, wants_pair) = {
            let mut state = self.shared.state.lock().unwrap();
            let Some(playback) = state.playback.as_mut() else {
                return Ok(());
            };
            let held = playback.x2_held;
            let announced = playback.source(
                Instant::now(),
                frame,
                pts,
                class.map_or(0, |class| class.kind),
                class.map(|class| class.motion),
                skipped,
                self.shared.refresh_hz.load(Ordering::Relaxed),
            )?;
            let held = (playback.x2_held != held).then_some(playback.x2_held);
            drop(state);
            if let Some(held) = held {
                self.shared
                    .log("info", "pacer.x2_held", if held { "on" } else { "off" });
            }
            announced
        };
        // Submit the mids, queue the pair behind them, then wait and
        // answer: waiting first left a GPU bubble between the last mid
        // and the pair. Answers still precede pushed/pair_ready below,
        // so the pacer sees the same call order as before.
        let (batch, submit_error) = self.submit(requests);

        let pending = self.push_pair(slot, arrived, wants_pair);
        // Answer even if the push (or part of the submit) failed: the
        // mids are already on the GPU, and leaving them unanswered
        // would strand their requests in the pacer. The first error
        // is returned only once every request has its answer.
        let mut first_error = submit_error;
        if let Some(batch) = batch
            && let Err(error) = self.answer(batch)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        match pending? {
            Some(Ok((waiter, mark, started))) => {
                let started = self.last_mid_done.map_or(started, |done| started.max(done));
                let job = (waiter, mark, started, self.pair_generation);
                match self.pair_tx.try_send(job) {
                    Ok(()) => {}
                    // Collector behind: drop this sample. The next
                    // pair's sample is fresher anyway, and queueing
                    // stale jobs behind a stuck fence helps nothing.
                    Err(mpsc::TrySendError::Full(_)) => {}
                    Err(mpsc::TrySendError::Disconnected(job)) => {
                        self.note_pair_wait_failed("pair cost collector is gone");
                        self.record_pair_cost(job.2.elapsed())?;
                    }
                }
            }
            // No outputs to fence on, or signalling failed: fall back to
            // the CPU-side cost, as before the async collector.
            Some(Err((error, started))) => {
                if let Some(error) = error {
                    self.note_pair_wait_failed(&format!("{error:#}"));
                }
                self.record_pair_cost(started.elapsed())?;
            }
            None => {}
        }
        let mut state = self.shared.state.lock().unwrap();
        if wants_pair {
            state.metrics.pairs.record(Instant::now());
        }
        // The recorder has its own lock; taking it under the state
        // lock stalls present behind a recording push. Note after
        // the drop, but stamp the moment from here so the source
        // still sorts before any skipped in-between pair_ready
        // dismisses below.
        let noted_at = Instant::now();
        let pushed = match state.playback.as_mut() {
            Some(playback) => {
                playback.pushed(id);
                if wants_pair {
                    playback.pair_ready(Instant::now())
                } else {
                    Ok(())
                }
            }
            None => Ok(()),
        };
        drop(state);
        if let Some(recorder) = &self.shared.recorder {
            recorder.note_at(
                Moment::Source {
                    id,
                    kind: class.map_or(0, |class| class.kind),
                    motion: class.map(|class| class.motion),
                    skipped,
                    pair_ms: None,
                },
                noted_at,
            );
        }
        pushed?;
        // The pair (or the pushed source frame) may make output due;
        // do not leave a polling present asleep until the next answer.
        self.shared.generated_signal.set();
        self.previous_slot = Some(slot);
        self.times.push_back(arrived);
        if self.times.len() > 3 {
            self.times.pop_front();
        }
        Ok(())
    }

    /// Queue the pair on the GPU and signal its fence mark for the
    /// cost collector, without waiting for it.
    fn push_pair(
        &mut self,
        slot: u32,
        arrived: Instant,
        wants_pair: bool,
    ) -> anyhow::Result<PairPending> {
        let _gpu = GENERATION.lock();
        let mut side = self.shared.side.lock().unwrap();
        if self.shared.generation().camera_warp
            && let Some(target) = self.shared.target
        {
            side.feed_mouse(target)?;
        }
        let started = Instant::now();
        side.stream
            .as_mut()
            .unwrap()
            .push(slot, host_ms(arrived), !wants_pair)?;
        // Do not wait for the pair here: mids queue behind it on the GPU
        // and present is fence-gated, so blocking only drains the
        // pipeline and stalls warp behind the GENERATION lock. The
        // collector stamps the cost when the fence lands.
        let pending = if wants_pair {
            Some(match side.outputs.as_mut() {
                Some(outputs) => match outputs.finish_async() {
                    Ok((waiter, mark)) => Ok((waiter, mark, started)),
                    Err(error) => Err((Some(error), started)),
                },
                None => Err((None, started)),
            })
        } else {
            None
        };
        // Read the report string here (the stream lives behind
        // GENERATION+side), parse it after both locks are dropped.
        // The outer Option is "due", the inner "stream exists", so
        // a missing stream still clears the calibration as before.
        let calibration_report = (self.shared.generation().camera_warp
            && self.calibration_read.elapsed() >= Duration::from_millis(250))
        .then(|| {
            self.calibration_read = Instant::now();
            side.stream.as_ref().map(|stream| stream.report())
        });
        drop(side);
        drop(_gpu);
        if let Some(report) = calibration_report {
            let calibration = report.as_deref().and_then(calibration);
            self.shared.state.lock().unwrap().metrics.calibration = calibration;
        }
        Ok(pending)
    }

    fn rebuild(&mut self, frame: &Picture) -> anyhow::Result<()> {
        {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            match &frame.pixels {
                Pixels::Gpu(_) => {
                    self.drop_stream(&mut side);
                    self.shared.frame_pool.clear();
                }
                Pixels::Cpu(_) => {
                    self.new_stream(&mut side, (frame.width, frame.height), None, true)?;
                }
            }
        }
        self.shared.new_playback(&self.runtime)?;
        self.shared.set_gpu_priority(&self.runtime);
        if self.shared.generation().camera_warp
            && let Err(error) = crate::mouse::listen()
        {
            self.shared
                .log("warn", "warp.no_mouse", format!("{error:#}"));
        }
        self.shared
            .log("info", "stream.rebuilt", "new generation settings");
        Ok(())
    }

    /// Returns the calibration report to parse once the caller has
    /// dropped GENERATION+side: outer Option is "due", inner is
    /// "stream exists".
    fn push_for_warp(
        &mut self,
        side: &mut Side,
        slot: u32,
        frame: Picture,
    ) -> anyhow::Result<Option<Option<String>>> {
        if let Some(target) = self.shared.target {
            side.feed_mouse(target)?;
        }
        let started = Instant::now();
        side.stream
            .as_mut()
            .unwrap()
            .push(slot, host_ms(frame.arrived), true)?;
        let cost = started.elapsed();
        let report = (self.calibration_read.elapsed() >= Duration::from_millis(250)).then(|| {
            self.calibration_read = Instant::now();
            side.stream.as_ref().map(|stream| stream.report())
        });
        let mut state = self.shared.state.lock().unwrap();
        state.metrics.pairs.record(Instant::now());
        state.metrics.pair = cost;
        state.pushed = Some(frame);
        self.previous_slot = Some(slot);
        Ok(report)
    }

    /// The output pool failed again: remember when it may be retried.
    /// Backoff doubles per consecutive failure (2 s, 4 s, ... 60 s),
    /// so a permanently broken pool is not remade on every rebuild
    /// or size change, while a transient failure still recovers.
    fn note_outputs_failed(&mut self) {
        self.outputs_failed = true;
        self.outputs_failures = self.outputs_failures.saturating_add(1);
        let backoff = Duration::from_secs((1_u64 << self.outputs_failures.min(6)).min(60));
        self.outputs_retry_at = Some(Instant::now() + backoff);
    }

    /// The pool proved itself (a queued mid, or a warp-only
    /// preallocate: warp never queues). Merely making the pool
    /// must not reset the count: make succeeding and then
    /// preallocate/queue failing used to pin every retry at the
    /// 2 s backoff forever instead of escalating.
    fn note_outputs_ok(&mut self) {
        self.outputs_failures = 0;
        self.outputs_retry_at = None;
    }

    fn drop_stream(&mut self, side: &mut Side) {
        *side = Side::default();
        self.shared.stream_generation.fetch_add(1, Ordering::AcqRel);
        // A rebuild may retry the output pool once the backoff has
        // run out; until then the failed latch stays, so the pool is
        // not attempted again on the very next frame.
        if self.outputs_failed && self.outputs_retry_at.is_none_or(|at| at <= Instant::now()) {
            self.outputs_failed = false;
            self.outputs_retry_at = None;
        }
        // Pair costs still in flight belong to the old stream; the new
        // generation tag keeps them out of the next playback. Rebuild
        // and new_stream both pass through here.
        self.pair_generation = self.pair_generation.wrapping_add(1);
        self.pool_exhausted_logged = false;
        self.shared.pool_len.store(0, Ordering::Relaxed);
        self.shared.pool_peak.store(0, Ordering::Relaxed);
        self.shared.pool_cap_hits.store(0, Ordering::Relaxed);
        self.previous_slot = None;
        self.times.clear();
        self.held.clear();
        // Frames from the dead stream must not be shown or warped
        // by the next one: warp-only output() would hand out the
        // old pushed picture, whose slot can collide with the new
        // stream's.
        let mut state = self.shared.state.lock().unwrap();
        state.incoming.clear();
        state.latest = None;
        state.pushed = None;
    }

    fn make_outputs(
        &mut self,
        side: &mut Side,
        size: (u32, u32),
        device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
        generation: &Generation,
        content: Content,
    ) {
        // A live pacing change may have sized the pool already;
        // shared generation alone would lose a raised ceiling.
        let desired = self.shared.pool_cap.load(Ordering::Relaxed);
        let cap = if desired > 0 {
            desired
        } else {
            output_cap(
                generation,
                content,
                self.shared.refresh_hz.load(Ordering::Relaxed),
            )
        };
        self.shared.pool_cap.store(cap, Ordering::Relaxed);
        match Outputs::new(&self.runtime, size, device, cap) {
            Ok(outputs) => {
                side.outputs = Some(outputs);
            }
            Err(error) => {
                self.shared.log(
                    "warn",
                    "generation.outputs_unavailable",
                    format!("{error:#}"),
                );
                self.note_outputs_failed();
                self.shared.warn_through_memory();
            }
        }
    }

    fn new_stream(
        &mut self,
        side: &mut Side,
        size: (u32, u32),
        device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
        warm: bool,
    ) -> anyhow::Result<()> {
        self.drop_stream(side);
        let generation = self.shared.generation();
        let content = self.shared.content();
        let make = if warm { Stream::new } else { Stream::cold };
        let stream = make(self.runtime.clone(), size, &generation, content)?;
        self.shared.mask_crosshair(&stream)?;
        if warm {
            self.note_stream(&stream);
        }
        side.stream = Some(stream);
        if !self.outputs_failed && std::env::var_os("FLYHIGHSCALING_DOWNLOAD_FRAMES").is_none() {
            self.make_outputs(side, size, device, &generation, content);
            // Stream::new is already warmed up, so the CPU path can
            // fill the pool here; the cold GPU path waits for
            // supply_frames to warm up (and possibly rebuild) first.
            if warm {
                self.preallocate_outputs(side);
            }
        }
        let mut state = self.shared.state.lock().unwrap();
        if let Some(playback) = state.playback.as_mut() {
            playback.reset(Instant::now())?;
        }
        state.metrics.render_size = Some(size);
        Ok(())
    }

    fn note_stream(&self, stream: &Stream) {
        let network = stream.network();
        let mut what = format!("{} × {}, {}", stream.size.0, stream.size.1, stream.model());
        if let Some((width, height)) = network {
            what += &format!(" at {width} × {height}");
        }
        self.shared.log("info", "stream.created", what);
        let mut state = self.shared.state.lock().unwrap();
        state.metrics.network = network;
        state.metrics.model = stream.model();
    }

    /// Fill the pool to the working set once the stream is warm, so
    /// take() in the hot path only ever reuses. Partial success keeps
    /// what was made; only a pool that got nothing counts as failed.
    fn preallocate_outputs(&mut self, side: &mut Side) {
        let generation = self.shared.generation();
        let ceiling = self
            .shared
            .state
            .lock()
            .unwrap()
            .pacing
            .ceiling(self.shared.refresh_hz.load(Ordering::Relaxed))
            .max(generation.ceiling(self.shared.refresh_hz.load(Ordering::Relaxed)));
        // Keep is queue+4 and queue is ceiling+2 for games: prefill
        // the whole working set, not ceiling+4 of it.
        // Video's queue is 40 whatever the ceiling, so size from the
        // queue, not the ceiling, or the working set grows texture
        // by texture on the hot path.
        let queue = queue_capacity(
            &generation,
            self.shared.content(),
            self.shared.refresh_hz.load(Ordering::Relaxed),
        ) as usize;
        let wanted =
            (ceiling as usize + 6).max(queue + 6) + 2 * usize::from(generation.camera_warp);
        let (made, cap, error) = {
            let Side {
                stream, outputs, ..
            } = side;
            let (Some(stream), Some(outputs)) = (stream.as_mut(), outputs.as_mut()) else {
                return;
            };
            let (made, error) = outputs.preallocate(stream, wanted);
            self.shared.note_pool(outputs);
            (made, outputs.cap(), error)
        };
        match error {
            None => {
                // Warp-only never queues a mid, so a clean
                // preallocate is its proof; other modes reset on
                // the first queued mid (see note_outputs_ok).
                if generation.warp_only() {
                    self.note_outputs_ok();
                }
                self.shared.log(
                    "info",
                    "generation.outputs_pool",
                    format!("preallocated {made}/{cap} textures"),
                )
            }
            Some(error) if made > 0 => self.shared.log(
                "warn",
                "generation.outputs_pool",
                format!("preallocated {made}/{cap} textures, then {error:#}"),
            ),
            Some(error) => {
                self.shared.log(
                    "warn",
                    "generation.outputs_unavailable",
                    format!("{error:#}"),
                );
                side.outputs = None;
                self.note_outputs_failed();
                self.shared.warn_through_memory();
            }
        }
    }

    fn import(&self, side: &mut Side, frame: &GpuFrame) {
        if side.no_import {
            return;
        }
        match side.stream.as_mut().unwrap().import_d3d11(frame.handle()) {
            Ok(slot) => {
                side.imported.insert(frame.id, slot);
                self.shared.through_memory.store(false, Ordering::Relaxed);
                // A rebuild after fixing the GPU choice retries the
                // import; success retires the hard warning, unless
                // the output pool is still downloading every mid.
                if !self.outputs_failed {
                    self.shared.clear_through_memory_warning();
                }
            }
            Err(error) => {
                side.no_import = true;
                self.shared.through_memory.store(true, Ordering::Relaxed);
                self.shared.warn_through_memory();
                self.shared
                    .log("warn", "capture.no_import", format!("{error:#}"));
            }
        }
    }

    fn supply_frames(&mut self) -> anyhow::Result<()> {
        let Some(wanted) = self.shared.frame_pool.wanted() else {
            return Ok(());
        };
        if !supported(wanted.size) {
            return Ok(());
        }
        let game = self.shared.content() == Content::Game;
        let (first, limit) = if game { GAME_FRAMES } else { VIDEO_FRAMES };
        let _gpu = GENERATION.lock();
        let mut guard = self.shared.side.lock().unwrap();
        let side = &mut *guard;
        let have = self
            .shared
            .frame_pool
            .keep_only(&wanted.device, wanted.size);
        // A transient pool failure used to latch until a manual
        // rebuild: every mid went through synchronous download for
        // the rest of the session. Retry once the backoff expires.
        if self.outputs_failed
            && side.outputs.is_none()
            && self.outputs_retry_at.is_some_and(|at| at <= Instant::now())
            && std::env::var_os("FLYHIGHSCALING_DOWNLOAD_FRAMES").is_none()
            && let Some(size) = side.stream.as_ref().map(|stream| stream.size)
        {
            self.outputs_failed = false;
            let generation = self.shared.generation();
            let content = self.shared.content();
            self.make_outputs(side, size, Some(&wanted.device), &generation, content);
            if side.outputs.is_some() {
                self.preallocate_outputs(side);
            }
        }
        let fresh = have == 0;
        let count = if fresh {
            self.new_stream(side, wanted.size, Some(&wanted.device), false)?;
            // A game pool that runs dry grows one frame per supply,
            // allocating and importing under GENERATION exactly when
            // the pipeline is busiest. Fill to the limit here instead,
            // alongside the stream warm-up that already holds the lock;
            // video keeps growing on demand, its limit is far larger.
            if game { limit } else { first }
        } else if wanted.more {
            (have + 1).min(limit)
        } else {
            have
        };
        let mut made = Vec::new();
        for _ in have..count {
            let frame = Arc::new(GpuFrame::new(&wanted.device, wanted.size)?);
            self.import(side, &frame);
            made.push(frame);
        }
        if fresh {
            if side.stream.as_mut().unwrap().warm_up()? == Warm::Outgrown {
                self.new_stream(side, wanted.size, Some(&wanted.device), false)?;
                for frame in &made {
                    self.import(side, frame);
                }
                let _ = side.stream.as_mut().unwrap().warm_up()?;
            }
            self.note_stream(side.stream.as_ref().unwrap());
            self.preallocate_outputs(side);
        }
        for frame in made {
            self.shared.frame_pool.add(frame);
        }
        Ok(())
    }

    fn input_slot(&mut self, side: &mut Side, pixels: &Pixels) -> anyhow::Result<u32> {
        let slot = match pixels {
            Pixels::Cpu(bytes) => side.stream.as_mut().unwrap().write_rgba(bytes)?,
            Pixels::Gpu(frame) => {
                if !side.imported.contains_key(&frame.id) {
                    self.import(side, frame);
                }
                match side.imported.get(&frame.id) {
                    Some(&slot) => slot,
                    None => side.stream.as_mut().unwrap().write_rgba(&frame.read()?)?,
                }
            }
        };
        self.held.push_back(pixels.clone());
        if self.held.len() > 2 + usize::from(self.shared.content() != Content::Game) {
            self.held.pop_front();
        }
        Ok(slot)
    }

    fn download(
        &mut self,
        side: &mut Side,
        t: f32,
    ) -> anyhow::Result<Option<(Pixels, Option<Held>)>> {
        let stream = side.stream.as_mut().unwrap();
        let Some(out) = stream.generate_slot(t)? else {
            return Ok(None);
        };
        let held = stream.held_output(out);
        Ok(Some((Pixels::Cpu(stream.read(out)?.into()), held)))
    }

    fn queue(&mut self, side: &mut Side, t: f32) -> anyhow::Result<Queued> {
        let stream = side.stream.as_mut().unwrap();
        let Some(outputs) = side.outputs.as_mut() else {
            return Ok(Queued::NoTexture);
        };
        self.shared.apply_pool_cap(outputs);
        let taken = outputs.take(stream)?;
        self.shared.note_pool(outputs);
        let Some((out, frame)) = taken else {
            self.note_outputs_ok();
            return Ok(Queued::Exhausted);
        };
        if !stream.generate_into(t, out)? {
            self.note_outputs_ok();
            return Ok(Queued::NotWritten);
        }
        let held = stream.held_output(out);
        let mark = outputs.mark()?;
        self.note_outputs_ok();
        Ok(Queued::Sent { frame, held, mark })
    }

    fn serve(&mut self, requests: Vec<Request>) -> anyhow::Result<()> {
        let (batch, submit_error) = self.submit(requests);
        let mut first_error = submit_error;
        if let Some(batch) = batch
            && let Err(error) = self.answer(batch)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Submit every wanted mid to the GPU and hand back the batch to
    /// answer once their fences land. Split from `answer` so `source`
    /// can queue the pair behind the mids before waiting on them: the
    /// wait-then-push order left the GPU idle for a CPU wakeup plus the
    /// answer loop between the last mid and the pair. The pacer still
    /// sees generated/skipped for the mids before pushed/pair_ready,
    /// exactly as when the pair was pushed after the answers; only the
    /// GPU submission moved earlier.
    ///
    /// Errors do not abandon the batch: the first one is collected
    /// and returned beside the batch, every wanted request still
    /// gets submitted or answered `None`, and the caller returns
    /// the error only after answering. A request left unanswered
    /// strands in the pacer and stalls every later one behind it.
    fn submit(&mut self, requests: Vec<Request>) -> (Option<Batch>, Option<anyhow::Error>) {
        let mut first_error = self.collect_pair_costs().err();
        let wanted: Vec<Request> = {
            let mut state = self.shared.state.lock().unwrap();
            let Some(playback) = state.playback.as_mut() else {
                return (None, first_error);
            };
            requests
                .into_iter()
                .filter(|request| {
                    let wanted = playback.wanted(request)
                        && host_ms(Instant::now()) <= playback.deadline(request);
                    if !wanted {
                        playback.dismiss(request);
                    }
                    wanted
                })
                .collect()
        };
        if wanted.is_empty() {
            return (None, first_error);
        }
        let game = self.shared.content() == Content::Game;
        let back = usize::from(!game);
        let at = |from_end: usize| {
            self.times
                .len()
                .checked_sub(from_end + back)
                .and_then(|index| self.times.get(index).copied())
        };
        let pair = (at(2), at(1));
        let started = Instant::now();
        let (made, waiter, (width, height)) = {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            let Some(size) = side.stream.as_ref().map(|stream| stream.size) else {
                // No stream to generate on (dropped, not yet remade):
                // dismiss every wanted request instead of stranding
                // them in the pacer unanswered.
                drop(side);
                drop(_gpu);
                let mut state = self.shared.state.lock().unwrap();
                if let Some(playback) = state.playback.as_mut() {
                    for request in &wanted {
                        playback.dismiss(request);
                    }
                }
                return (None, first_error);
            };
            let mut made = Vec::with_capacity(wanted.len());
            for request in &wanted {
                // A newer source frame may have landed while this batch was
                // being served; generating expired mids only delays its pair.
                let expired = {
                    let state = self.shared.state.lock().unwrap();
                    state.playback.as_ref().is_some_and(|playback| {
                        host_ms(Instant::now()) > playback.deadline(request)
                    })
                };
                if expired {
                    made.push(Made::Done(None, Duration::ZERO));
                    continue;
                }
                let queued = match self.queue(&mut side, request.t) {
                    Ok(queued) => queued,
                    Err(error) => {
                        self.shared
                            .log("warn", "generation.outputs_failed", format!("{error:#}"));
                        side.outputs = None;
                        self.note_outputs_failed();
                        self.shared.warn_through_memory();
                        Queued::NoTexture
                    }
                };
                if matches!(queued, Queued::Exhausted) && !self.pool_exhausted_logged {
                    self.pool_exhausted_logged = true;
                    if let Some(outputs) = side.outputs.as_ref() {
                        self.shared.log(
                            "warn",
                            "generation.outputs_exhausted",
                            format!(
                                "pool exhausted at {}/{} (peak {}): {}",
                                outputs.len(),
                                outputs.cap(),
                                outputs.peak(),
                                if game {
                                    "skipping mids instead of downloading"
                                } else {
                                    "downloading mids"
                                }
                            ),
                        );
                    }
                }
                made.push(match queued {
                    // In a game a synchronous download under the
                    // GENERATION lock costs more latency than the mid
                    // is worth; video keeps the frame and downloads.
                    Queued::Exhausted if game => Made::Done(None, Duration::ZERO),
                    Queued::NoTexture | Queued::Exhausted => {
                        self.shared.pool_downloads.fetch_add(1, Ordering::Relaxed);
                        let at = Instant::now();
                        // A failed download answers this request
                        // `None` and is reported after the batch;
                        // the rest still get their mids.
                        let generated = match self.download(&mut side, request.t) {
                            Ok(generated) => generated,
                            Err(error) => {
                                if first_error.is_none() {
                                    first_error = Some(error);
                                }
                                None
                            }
                        };
                        Made::Done(generated, at.elapsed())
                    }
                    Queued::NotWritten => Made::Done(None, Duration::ZERO),
                    queued => Made::Queued(queued),
                });
            }
            let waiter = match side.outputs.as_ref().map(Outputs::waiter).transpose() {
                Ok(waiter) => waiter,
                Err(error) => {
                    self.shared
                        .log("warn", "generation.outputs_failed", format!("{error:#}"));
                    None
                }
            };
            (made, waiter, size)
        };
        (
            Some(Batch {
                wanted,
                made,
                waiter,
                size: (width, height),
                started,
                pair,
            }),
            first_error,
        )
    }

    /// Wait each submitted mid's fence in order and answer the pacer.
    /// Costs are stamped at fence completion as before; when `source`
    /// queued the pair in between, a mid that finished during the push
    /// submit stamps its cost at the wait's return instead, overstating
    /// the first such mid by at most the push's CPU time.
    fn answer(&mut self, batch: Batch) -> anyhow::Result<()> {
        let Batch {
            wanted,
            made,
            waiter,
            size: (width, height),
            started,
            pair,
        } = batch;
        let mut last = started;
        let mut first_error = None;
        let mut answered_any = false;
        // Marks land in order on one queue: after a wait fails,
        // waiting on each later mid only multiplies the stall.
        let mut fence_dead = false;
        for (request, made) in wanted.iter().zip(made) {
            let (generated, cost) = match made {
                Made::Queued(Queued::Sent { frame, held, mark }) => {
                    match (!fence_dead)
                        .then(|| waiter.as_ref().map(|waiter| waiter.wait(mark)))
                        .flatten()
                    {
                        Some(Ok(())) => {
                            answered_any = true;
                            let now = Instant::now();
                            let cost = now.saturating_duration_since(last);
                            last = now;
                            (Some((Pixels::Gpu(frame), held)), cost)
                        }
                        Some(Err(error)) => {
                            fence_dead = true;
                            self.shared
                                .log("warn", "generation.wait_failed", format!("{error:#}"));
                            (None, Duration::ZERO)
                        }
                        None => (None, Duration::ZERO),
                    }
                }
                Made::Queued(_) => (None, Duration::ZERO),
                Made::Done(generated, cost) => (generated, cost),
            };
            let arrived = match pair {
                (Some(before), Some(after)) => {
                    before + after.saturating_duration_since(before).mul_f32(request.t)
                }
                (_, after) => after.unwrap_or_else(Instant::now),
            };
            let now = Instant::now();
            let mut state = self.shared.state.lock().unwrap();
            let sequence = state.latest.as_ref().map_or(0, |frame| frame.sequence);
            if generated.is_some() {
                state.metrics.synthesis = cost;
                state.metrics.completed.record(now);
            }
            if let Some(playback) = state.playback.as_mut()
                && let Err(error) = playback.answer(
                    now,
                    request,
                    generated.map(|(pixels, held)| Picture {
                        sequence,
                        width,
                        height,
                        arrived,
                        pixels,
                        held,
                    }),
                    cost,
                )
                && first_error.is_none()
            {
                // Keep answering the rest of the batch; the first
                // error is returned once everyone has an answer.
                first_error = Some(error);
            }
            drop(state);
            self.shared.generated_signal.set();
        }
        if answered_any {
            self.last_mid_done = Some(last);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

enum Queued {
    Sent {
        frame: Arc<GpuFrame>,
        held: Option<Held>,
        mark: u64,
    },
    NotWritten,
    /// No pool at all (unavailable or disabled): download instead.
    NoTexture,
    /// The pool exists but every texture is in use at its cap.
    Exhausted,
}

enum Made {
    Queued(Queued),
    Done(Option<(Pixels, Option<Held>)>, Duration),
}

/// A queued pair's fence mark for the cost collector, or why there is
/// none to wait on. `None` when no pair was wanted at all.
type PairPending = Option<Result<(Arc<Waiter>, u64, Instant), (Option<anyhow::Error>, Instant)>>;

/// Mids submitted to the GPU, waiting to be answered to the pacer.
struct Batch {
    wanted: Vec<Request>,
    made: Vec<Made>,
    waiter: Option<Waiter>,
    size: (u32, u32),
    started: Instant,
    pair: (Option<Instant>, Option<Instant>),
}

fn calibration(report: &str) -> Option<WarpCalibration> {
    #[derive(serde::Deserialize)]
    struct Report {
        camera_warp: Option<WarpCalibration>,
    }
    serde_json::from_str::<Report>(report).ok()?.camera_warp
}

#[cfg(test)]
pub(crate) fn tests_calibration(report: &str) -> Option<WarpCalibration> {
    calibration(report)
}

fn pacer_options(
    mut options: PacerOptions,
    generation: &Generation,
    content: Content,
    polling: bool,
    refresh_hz: u32,
) -> PacerOptions {
    options.low_latency = u32::from(content == Content::Game);
    options.spread = if content == Content::Game {
        generation.spread(polling)
    } else {
        1.
    };
    options.lookahead = u32::from(content != Content::Game);
    options.mode = match generation.rate {
        OutputRate::Auto => 0,
        OutputRate::Multiplier => 1,
        OutputRate::Display => 2,
        OutputRate::Fps => 3,
        OutputRate::Warp => 0,
    };
    options.max_factor = generation.ceiling(refresh_hz);
    options.factor = generation.factor;
    // The engine default delay floor is 60 ms. Games pin it to 0
    // (low_latency is meant to bypass it, but the schedule must
    // never add it back); video pins one 30 fps interval, enough
    // buffer for an even pace without lip-sync drift on top of the
    // lookahead frame it already holds.
    options.delay_floor_ms = if content == Content::Game { 0. } else { 34. };
    options.queue_capacity = queue_capacity(generation, content, refresh_hz);
    options.target_fps = f64::from(generation.fps);
    // Uncapped is the explicit opt-in to frames past the refresh rate;
    // it overrides the cap while it is on, without rewriting the setting.
    options.limit_to_display =
        u32::from(generation.limit_to_display && !crate::present::uncapped());
    options.compute_budget = match generation.gpu_limit {
        // 90% of the GPU for generation starves the game, lengthens the
        // source interval and feeds back into more delay.
        0 if content == Content::Game => 0.6,
        // Video shares the GPU with the decoder and compositor;
        // 0.9 starves them and the source starts dropping frames.
        0 => 0.75,
        percent => f64::from(percent) / 100.,
    };
    options
}

/// Raises the Windows timer resolution to 1 ms for the session's life:
/// without it condvar wait_timeout and sleeps round up to the default
/// ~15.6 ms tick. Refcounted so overlapping sessions share one
/// timeBeginPeriod/timeEndPeriod pair.
struct TimerResolution;

static TIMER: Mutex<(usize, bool)> = Mutex::new((0, false));

impl TimerResolution {
    fn new() -> Self {
        let mut timer = TIMER.lock().unwrap();
        if timer.0 == 0 {
            // TIMERR_NOERROR is 0; anything else means the period was
            // not raised, and a matching timeEndPeriod must not be
            // issued for a begin that never took.
            let result = unsafe { windows::Win32::Media::timeBeginPeriod(1) };
            timer.1 = result == 0;
            if !timer.1 {
                diagnostics::event(
                    "warn",
                    "timer.resolution_failed",
                    None,
                    format!("timeBeginPeriod(1) returned {result}"),
                );
            }
        }
        timer.0 += 1;
        Self
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        let mut timer = TIMER.lock().unwrap();
        timer.0 = timer.0.saturating_sub(1);
        if timer.0 == 0 && timer.1 {
            timer.1 = false;
            unsafe {
                windows::Win32::Media::timeEndPeriod(1);
            }
        }
    }
}

/// Sets the flag when the supervisor thread ends, however it
/// ends: dropping a Session only asks it to stop, and the app
/// must not start a replacement on the same target (two
/// captures, two overlays, double VRAM) until this is set.
struct Finished(Arc<AtomicBool>);

impl Drop for Finished {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Releases the stream even if the worker panics: a leaked
/// GPU-priority registration would pin the process class.
struct ReleaseStream(Arc<Shared>);

impl Drop for ReleaseStream {
    fn drop(&mut self) {
        self.0.release_stream();
    }
}

pub(crate) struct Session {
    shared: Arc<Shared>,
    finished: Arc<AtomicBool>,
}

impl Session {
    pub(crate) fn start(
        target: Target,
        preview: bool,
        tearing: bool,
        debug: Arc<AtomicBool>,
        engine: EngineInstallation,
        generation: Generation,
        gpu: Option<String>,
    ) -> Self {
        static SESSION_ID: AtomicU64 = AtomicU64::new(1);
        let id = SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let timer = TimerResolution::new();
        host_ms(Instant::now());
        let zones = if matches!(target, Target::Monitor(_)) {
            Observer::new(debug.clone())
                .map_err(|err| {
                    diagnostics::event("warn", "zones.unavailable", Some(id), err.to_string());
                })
                .ok()
        } else {
            None
        };
        let generation = generation.for_session();
        // A browser filling the monitor is a game, not a video: the
        // video path would add a whole frame of lookahead.
        let plays_video = crate::capture::plays_video(target) && !target.fills_monitor();
        let shared = Arc::new(Shared {
            id,
            zones,
            generation: Mutex::new(generation),
            state: Mutex::new(State {
                pacing: generation,
                // Capture starts before any playback exists (and warp-only
                // never makes one), so game-ness cannot wait for
                // new_playback to set it.
                game: content_of(&generation, plays_video) == Content::Game,
                ..State::default()
            }),
            target: Some(target),
            // Present keeps this current; seed it so the first
            // pacer options already size for the real refresh.
            refresh_hz: AtomicU32::new(target.refresh_hz()),
            plays_video,
            engine_gpu: gpu.clone(),
            started: Some(Instant::now()),
            trace_folder: std::env::var_os("FLYHIGHSCALING_PACER_TRACE").map(Into::into),
            recorder: Recorder::start().map(Arc::new),
            ..Shared::default()
        });
        if let Some((space, bits)) = target.monitor().and_then(adapters::colour) {
            shared.log(
                "info",
                "display.colour",
                format!("colour space {space}, {bits} bits per colour"),
            );
            if space == 12 {
                shared.hdr.store(true, Ordering::Relaxed);
            }
        }
        shared.log(
            "info",
            "session.started",
            format!(
                "{target:?}; FlyHigh {}; preview={preview}; tearing={tearing}; engine GPU {}",
                engine.version,
                gpu.as_deref().unwrap_or("automatic")
            ),
        );
        crate::recording::write(
            shared.clone(),
            serde_json::json!({
                "generation": generation,
                "engine_gpu": gpu,
                "preview": preview,
                "tearing": tearing,
                "uncapped": present::uncapped(),
            }),
        );
        let finished = Arc::new(AtomicBool::new(false));
        let supervisor = shared.clone();
        let supervisor_finished = Finished(finished.clone());

        thread::spawn(move || {
            // The timer guard lives here, not in Session: dropping
            // the Session must not lower the resolution under a
            // supervisor that is still tearing down.
            let _timer = timer;
            let _finished = supervisor_finished;
            let capture = match target.start(supervisor.clone()) {
                Ok(capture) => capture,
                Err(error) => {
                    supervisor.fail("capture.start_failed", format!("{error:#}"));
                    supervisor.stop();
                    return;
                }
            };
            let worker = supervisor.clone();
            let generator = thread::spawn(move || {
                let _release = ReleaseStream(worker.clone());
                let _mmcss = crate::mmcss::games();
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                }
                if let Err(error) = worker.interpolate(&engine) {
                    worker.fail("engine.failed", format!("{error:#}"));
                }
            });

            if let Err(error) = present::run(target, &supervisor, preview, tearing, &debug, || {
                capture.is_finished()
            }) {
                supervisor.fail("present.failed", format!("{error:#}"));
            }
            supervisor.stop();
            let stopped = if capture.is_finished() {
                capture.wait()
            } else {
                capture.stop()
            };
            if let Err(error) = stopped {
                supervisor.fail("capture.failed", format!("Windows capture: {error:#}"));
            }
            if generator.join().is_err() {
                supervisor.fail("engine.worker_failed", "FlyHigh worker panicked");
            }
            supervisor.log("info", "session.stopped", "Session ended");
        });

        Self { shared, finished }
    }

    pub(crate) fn failed(&self) -> bool {
        self.shared.failed()
    }

    /// Ask the supervisor to stop without dropping the Session:
    /// the app parks it in its dying list until `finished`.
    pub(crate) fn stop(&self) {
        self.shared.stop();
    }

    /// The supervisor thread has ended; only then may a new
    /// session start on the same target.
    pub(crate) fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// Alive with frames and no error: the only state that earns
    /// a restart-backoff reset for age alone.
    pub(crate) fn healthy(&self) -> bool {
        let state = self.shared.state.lock().unwrap();
        !self.shared.stopped() && state.error.is_none() && state.latest.is_some()
    }

    pub(crate) fn rebuild(&self, generation: Generation) {
        // A transient warp failure latches only until a rebuild.
        self.shared.warp_failed.store(false, Ordering::Release);
        let generation = generation.for_session();
        *self.shared.generation.lock().unwrap() = generation;
        let cap = output_cap(
            &generation,
            self.shared.content(),
            self.shared.refresh_hz.load(Ordering::Relaxed),
        );
        self.shared.pool_cap.store(cap, Ordering::Relaxed);
        let mut state = self.shared.state.lock().unwrap();
        state.pacing = generation;
        state.game = content_of(&generation, self.shared.plays_video) == Content::Game;
        drop(state);
        self.shared.rebuild.store(true, Ordering::Release);
        self.shared.work.notify_all();
        self.shared.log(
            "info",
            "generation.rebuild",
            "new settings: the stream is made anew",
        );
    }

    pub(crate) fn set_pacing(&self, generation: Generation) -> anyhow::Result<()> {
        let generation = generation.for_session();
        let content = self.shared.content();
        let mut state = self.shared.state.lock().unwrap();
        state.pacing = generation;
        if let Some(playback) = state.playback.as_mut() {
            let polling = self.shared.polling.load(Ordering::Relaxed);
            let options = pacer_options(
                playback.pacer_options(),
                &generation,
                content,
                polling,
                self.shared.refresh_hz.load(Ordering::Relaxed),
            );
            playback.set_pacer_options(Instant::now(), &options)?;
        }
        drop(state);
        let cap = output_cap(
            &generation,
            content,
            self.shared.refresh_hz.load(Ordering::Relaxed),
        );
        self.shared.pool_cap.store(cap, Ordering::Relaxed);
        self.shared.log(
            "info",
            "pacer.options",
            format!(
                "{:?}, up to x{}, x{}, {} fps, cap at refresh {}, pool cap {cap}",
                generation.rate,
                generation.max_factor,
                generation.factor,
                generation.fps,
                generation.limit_to_display
            ),
        );
        Ok(())
    }

    pub(crate) fn live_cost(
        &self,
    ) -> Option<(
        crate::gpu_cost::Cost,
        f32,
        (u32, u32),
        crate::gpu_cost::Kind,
    )> {
        self.shared.live_cost()
    }

    pub(crate) fn warning(&self) -> Option<String> {
        self.shared.warning()
    }

    pub(crate) fn generation(&self) -> Generation {
        self.shared.generation()
    }

    pub(crate) fn age(&self) -> Duration {
        self.shared
            .started
            .map_or(Duration::ZERO, |at| at.elapsed())
    }

    pub(crate) fn status(&self) -> String {
        let state = self.shared.state.lock().unwrap();
        if let Some(error) = &state.error {
            return error.clone();
        }
        if self.shared.stopped() {
            return "Source closed. Toggle interpolation to retry.".into();
        }
        match &state.latest {
            Some(frame) => {
                let mut status = format!("{} × {}   {}", frame.width, frame.height, state.status());
                if let Some(load) = self.shared.overloaded() {
                    status += &format!("   GPU at {:.0}%: cap the game's FPS", load * 100.);
                }
                if let Some(warning) = self.shared.warning() {
                    status += &format!("   {warning}");
                }
                status
            }
            None if self
                .shared
                .started
                .is_some_and(|started| started.elapsed() >= NO_PICTURE)
                && self.shared.target.is_some_and(Target::fills_monitor) =>
            {
                "No picture: set the game to borderless or windowed full screen".into()
            }
            None => "Waiting for frames".into(),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

#[cfg(test)]
mod tests;
