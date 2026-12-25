use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    capture::Target,
    diagnostics,
    framegen::{Classification, EngineInstallation, Held, PacerOptions, Request, Runtime, Stream},
    gpu_frames::{FramePool, GpuFrame},
    gpu_outputs::{Outputs, Waiter},
    pacing::{Playback, host_ms},
    preferences::{Content, Generation, GpuPriority, Model, OutputRate, Quality},
    present,
    recording::{Moment, Recorder},
    zones::Observer,
};

pub(crate) static GENERATION: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

static GPU_PRIORITY_WISHES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

// The priority belongs to the whole process: one session asking for realtime keeps it for all.
fn process_gpu_priority(wishes: &[(u64, bool)]) -> Option<bool> {
    (!wishes.is_empty()).then(|| wishes.iter().any(|&(_, realtime)| realtime))
}

pub(crate) fn preload(engine: &EngineInstallation) -> anyhow::Result<()> {
    let started = Instant::now();
    let _gpu = GENERATION.lock();
    let capture = crate::adapters::capture();
    let fresh = !Runtime::is_loaded(&engine.root, capture.clone());
    Runtime::shared(&engine.root, capture)?;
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

const INCOMING: usize = 2;

const GAME_FRAMES: (usize, usize) = (5, 12);
const VIDEO_FRAMES: (usize, usize) = (6, 24);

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

    /// How smooth the last two seconds were. A plain average hides a picture that stays: it is one of 240, and yet it is
    /// what one sees. With each picture counted for as long as it stays, 120 even ones a second are 120, and with some
    /// that stay longer they are fewer. On a display that shows whole pictures they stay for whole refreshes.
    fn motion(&self, now: Instant, refresh_hz: Option<u32>) -> Option<Motion> {
        let recent: Vec<_> = (self.0.iter())
            .filter(|time| now.saturating_duration_since(**time) <= RATE_WINDOW)
            .collect();
        let refresh = refresh_hz
            .filter(|&hz| hz > 0)
            .map(|hz| 1.0 / f64::from(hz));
        let mut stays = Vec::new();
        let mut carried = 0.0;
        for pair in recent.windows(2) {
            let stay = pair[1].duration_since(*pair[0]).as_secs_f64() + carried;
            carried = 0.0;
            match refresh {
                // the next one came within the same refresh: it was never seen
                Some(refresh) if stay < 0.5 * refresh => carried = stay,
                Some(refresh) => stays.push((stay / refresh).round() * refresh),
                None => stays.push(stay),
            }
        }
        let longest = stays.iter().copied().fold(0.0, f64::max);
        // the one that is there now, once it stays longer than all the others
        let last = now
            .saturating_duration_since(**recent.last()?)
            .as_secs_f64();
        if last > longest + refresh.unwrap_or(0.0) {
            stays.push(last);
        }
        let squares: f64 = stays.iter().map(|stay| stay * stay).sum();
        (stays.len() >= 2 && squares > 0.0).then(|| Motion {
            fps: stays.iter().sum::<f64>() / squares,
            longest_ms: 1000.0 * stays.iter().copied().fold(0.0, f64::max),
        })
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
    copy: Duration,
    synthesis: Duration,
    draw: Duration,
    age: Smoothed,
    display: Smoothed,
    latency: [VecDeque<f32>; 2],
    screen: [u64; 3],
    polled: u64,
    busy: u64,
    late: u64,
    warped: Rate,
    warp: Smoothed,
    warp_recent: VecDeque<f64>,
    warp_started: Option<Instant>,
    camera: Smoothed,
    warp_missed: u64,
    calibration: Option<WarpCalibration>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Motion {
    pub fps: f64,
    pub longest_ms: f64,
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
    pub gaps_ms: Option<(f64, f64)>,
    pub extent: Option<(u32, u32)>,
    pub late: u64,
    pub busy: u64,
    pub warp: Option<WarpHud>,
    pub recorded: Option<Duration>,
    /// None: not asked for.
    pub motion: Option<Option<Motion>>,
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
    page: Option<Picture>,
    incoming: VecDeque<Picture>,
    dropped: u32,
    playback: Option<Playback>,
    anchor: Option<Instant>,
    pacing: Generation,
    warp_only: bool,
    pushed: Option<Picture>,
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
    shows_pages: AtomicBool,
    /// The output is a window of its own: it has to show the page as well.
    preview: bool,
    preview_closed: AtomicBool,
    video_started: AtomicBool,
    video: Mutex<crate::video_area::VideoArea>,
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
    pub(crate) cover: crate::present::cover::Cover,
    state: Mutex<State>,
    work: Condvar,
    side: Mutex<Side>,
    streams_dropped: AtomicU64,
    warp_failed: AtomicBool,
    pub(crate) generated_signal: Signal,
    polling: AtomicU64,
    lost: AtomicBool,
    crosshair: Mutex<Option<crate::crosshair::Shape>>,
    crosshair_changed: AtomicBool,
    through_memory: AtomicBool,
}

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
    mouse_read: Option<u64>,
    captured: Option<bool>,
}

type MouseSince = fn(u64) -> (Vec<crate::mouse::Motion>, u64);

fn read_mouse(read: &mut Option<u64>, since: MouseSince) -> Vec<crate::mouse::Motion> {
    let (motion, last) = since(read.unwrap_or(u64::MAX));
    *read = Some(last);
    motion
}

impl Side {
    fn feed_mouse(&mut self, target: Target) -> anyhow::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Ok(());
        };
        for motion in read_mouse(&mut self.mouse_read, crate::mouse::since) {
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

const WARP_WAIT: Duration = Duration::from_millis(4);

struct SentWarp {
    texture: Arc<GpuFrame>,
    waiter: Waiter,
    mark: u64,
    streams_dropped: u64,
}
const WARP_LEAD_MAX: Duration = Duration::from_millis(6);
const WARP_RECENT: usize = 120;
const WARP_MARGIN_MS: f64 = 0.25;

#[derive(Clone, Copy, Default, Debug, serde::Deserialize)]
#[serde(default)]
pub(crate) struct WarpCalibration {
    pub on: bool,
    pub captured: bool,
    pub r: f64,
    pub lag_ms: f64,
}

impl Shared {
    fn generation(&self) -> Generation {
        *self.generation.lock().unwrap()
    }

    fn new_playback(&self, runtime: &Arc<Runtime>) -> anyhow::Result<()> {
        let content = self.content();
        let mut state = self.state.lock().unwrap();
        let polling = Polling::unpack(self.polling.load(Ordering::Relaxed));
        let options = pacer_options(runtime.pacer_defaults()?, &state.pacing, content, polling);
        let mut pacer = crate::framegen::Pacer::new(runtime.clone(), &options)?;
        if self.trace_folder.is_some() {
            pacer.record("FlyHighScaling")?;
        }
        let mut playback = Playback::new(pacer, content != Content::Game);
        playback.recorder = self.recorder.clone();
        state.playback = Some(playback);
        Ok(())
    }

    fn content(&self) -> Content {
        match self.generation().content {
            Content::Auto if self.plays_video => Content::Video,
            Content::Auto => Content::Game,
            content => content,
        }
    }

    pub(crate) fn plays_video(&self) -> bool {
        self.content() != Content::Game
    }

    /// Video only in browsers is on, and Content is not Game: the video in the page is found, and only the video is
    /// generated for.
    pub(crate) fn follows_video(&self) -> bool {
        self.shows_pages.load(Ordering::Relaxed) && { self.generation().finds_video() }
    }

    pub(crate) fn stop_following_video(&self) {
        let followed = self.follows_video();
        self.shows_pages.store(false, Ordering::Relaxed);
        if followed {
            self.log("warn", "video.not_followed", "the whole window is used");
        }
    }

    pub(crate) fn video_capture(
        &self,
        now: Instant,
        changed: &crate::source_clock::Changed,
        painted: Vec<crate::video_area::Part>,
    ) -> crate::gpu_frames::Counts {
        let mut video = self.video.lock().unwrap();
        video.paints(painted);
        let capture = video.capture(host_ms(now), changed);
        if video.started() {
            self.video_started.store(true, Ordering::Release);
        }
        match capture {
            crate::video_area::Capture::Frame => crate::gpu_frames::Counts::Frame,
            crate::video_area::Capture::Page => crate::gpu_frames::Counts::Seen,
        }
    }

    /// The newest frame of the source, as the window itself shows it.
    pub(crate) fn latest(&self) -> Option<Picture> {
        self.state.lock().unwrap().latest.clone()
    }

    /// The window with the output is gone, and nobody but the user closes the preview.
    pub(crate) fn preview_closed(&self) {
        self.preview_closed.store(self.preview, Ordering::Release);
    }

    /// The page has changed, its video has not.
    pub(crate) fn page_changed(
        &self,
        (width, height): (u32, u32),
        arrived: Instant,
        gpu: Arc<crate::gpu_frames::GpuFrame>,
    ) {
        if !self.preview {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let sequence = state.latest.as_ref().map_or(0, |frame| frame.sequence);
        state.page = Some(Picture {
            sequence,
            width,
            height,
            arrived,
            pixels: Pixels::Gpu(gpu),
            held: None,
        });
    }

    /// The page with its video as the window shows it now, for the preview.
    pub(crate) fn page(&self) -> Option<Picture> {
        self.state.lock().unwrap().page.clone()
    }

    pub(crate) fn video_window(&self, fullscreen: bool) {
        let refresh_hz = self.refresh_hz.load(Ordering::Relaxed);
        let mut video = self.video.lock().unwrap();
        video.set_window(fullscreen, refresh_hz);
    }

    /// What of the window the output covers now.
    pub(crate) fn video_view(&self, now: Instant) -> crate::video_area::View {
        if self.follows_video() {
            self.video.lock().unwrap().view(host_ms(now))
        } else {
            crate::video_area::View::default()
        }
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
        self.state.lock().unwrap().metrics.display.record(lag);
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
        let started = Instant::now();
        let Some(gpu) = GENERATION.try_lock_for(WARP_WAIT) else {
            self.state.lock().unwrap().metrics.warp_missed += 1;
            return None;
        };
        let mut mouse_read = started;
        let sent = (|| -> anyhow::Result<Option<SentWarp>> {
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
            side.feed_mouse(target)?;
            let (Some(stream), Some(outputs)) = (side.stream.as_mut(), side.outputs.as_mut())
            else {
                return Ok(None);
            };
            let Some((out, texture)) = outputs.take(stream)? else {
                return Ok(None);
            };
            mouse_read = Instant::now();
            if !stream.warp_into(held, host_ms(mouse_read), out)? {
                return Ok(None);
            }
            Ok(Some(SentWarp {
                texture,
                waiter: outputs.waiter()?,
                mark: outputs.mark()?,
                streams_dropped: self.streams_dropped.load(Ordering::Relaxed),
            }))
        })();
        drop(gpu);
        let turned = sent.and_then(|sent| {
            let Some(sent) = sent else {
                return Ok(None);
            };
            sent.waiter.wait(sent.mark)?;
            if self.streams_dropped.load(Ordering::Acquire) != sent.streams_dropped {
                self.state.lock().unwrap().metrics.warp_missed += 1;
                return Ok(None);
            }
            let pixels = Pixels::Gpu(sent.texture);
            #[cfg(test)]
            tests_warp_sample(mouse_read, &pixels);
            Ok(Some(pixels))
        });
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
        let state = self.state.lock().unwrap();
        let metrics = &state.metrics;
        if metrics.warped.per_second(Instant::now()) <= 0.0 || metrics.warp_recent.is_empty() {
            return Duration::ZERO;
        }
        let mut recent: Vec<f64> = metrics.warp_recent.iter().copied().collect();
        recent.sort_by(f64::total_cmp);
        let p95 = recent[(recent.len() * 95 / 100).min(recent.len() - 1)];
        Duration::from_secs_f64((p95 + WARP_MARGIN_MS) / 1000.0).min(WARP_LEAD_MAX)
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

    pub(crate) fn capture(&self, width: u32, height: u32, arrived: Instant, pixels: Pixels) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.metrics.distinct.record(Instant::now());
        let sequence = state.latest.as_ref().map_or(1, |frame| frame.sequence + 1);
        let picture = Picture {
            sequence,
            width,
            height,
            arrived,
            pixels,
            held: None,
        };
        if state.incoming.len() >= INCOMING {
            state.incoming.pop_front();
            state.dropped += 1;
            state.metrics.busy += 1;
        }
        state.incoming.push_back(picture.clone());
        if self.preview {
            state.page = Some(picture.clone());
        }
        state.latest = Some(picture);
        self.work.notify_all();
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

    pub(crate) fn steady_factor(&self, hz: u32, direct: bool, held: Option<u32>) -> Option<u32> {
        if self.content() != Content::Game {
            return None;
        }
        let state = self.state.lock().unwrap();
        let pacing = &state.pacing;
        if pacing.even_pacing || pacing.camera_warp {
            return None;
        }
        let playback = state.playback.as_ref()?;
        let factor = whole_factor(pacing, playback.source_hz()?, f64::from(hz), direct, held)?;
        playback.has_time_for(factor).then_some(factor)
    }

    pub(crate) fn set_polling(&self, polling: Polling) {
        let packed = Polling::pack(polling);
        if self.polling.swap(packed, Ordering::Relaxed) == packed {
            return;
        }
        let content = self.content();
        let mut state = self.state.lock().unwrap();
        let pacing = state.pacing;
        let Some(playback) = state.playback.as_mut() else {
            return;
        };
        let options = pacer_options(playback.pacer_options(), &pacing, content, polling);
        let result = playback.set_pacer_options(Instant::now(), &options);
        drop(state);
        match result {
            Ok(()) => self.log(
                "info",
                "pacer.polling",
                format!(
                    "{}; least gap {:.2} ms; spread {}; steady x{}",
                    polling.gap.is_some(),
                    options.min_present_interval_ms,
                    options.spread,
                    polling.steady
                ),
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
            state
                .metrics
                .age
                .record(now.saturating_duration_since(captured));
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
        self.state.lock().unwrap().error.is_some()
    }

    pub(crate) fn playback_status(&self) -> &'static str {
        self.state.lock().unwrap().status()
    }

    fn pace(&self) -> crate::framegen::Pace {
        let source_fps = self
            .pacer_report()
            .and_then(|report| serde_json::from_str::<serde_json::Value>(&report).ok())
            .and_then(|report| report["source_hz"].as_f64())
            .unwrap_or_default();
        crate::framegen::Pace {
            refresh_hz: self.refresh_hz.load(Ordering::Relaxed),
            source_fps,
        }
    }

    pub(crate) fn pacer_report(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .playback
            .as_ref()
            .map(Playback::report)
    }

    pub(crate) fn hud_metrics(&self) -> HudMetrics {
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
        HudMetrics {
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
            recorded: self.recorder.as_ref().map(|recorder| recorder.elapsed()),
            motion: None,
        }
    }

    /// `refresh_hz` of a display that shows whole pictures only.
    pub(crate) fn motion(&self, refresh_hz: Option<u32>) -> Option<Motion> {
        let state = self.state.lock().unwrap();
        state.metrics.rendered.motion(Instant::now(), refresh_hz)
    }

    pub(crate) fn latency(&self) -> String {
        let (latency, display, screen, polled) = {
            let state = self.state.lock().unwrap();
            let metrics = &state.metrics;
            (
                metrics.latency.clone(),
                metrics.display.ms(),
                metrics.screen,
                metrics.polled,
            )
        };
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
             (composed {composed} · plane {plane} · direct {direct}) · polled {}",
            kind("source", &latency[0]),
            kind("in-between", &latency[1]),
            display,
            polled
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
        (
            format!(
                "Input {:.1} · Unique {:.1} · Drawn {:.1} · Generated {:.1} FPS",
                metrics.source.per_second(now),
                metrics.distinct.per_second(now),
                metrics.rendered.per_second(now),
                metrics.synthesized.per_second(now)
            ),
            format!(
                "Copy {:.1} ms @ {:.0} FPS · FG {} / {:.1} ms · Draw {:.1} · Age {:.1} ms · Display {:.1} ms | Late {} · Busy {}{}",
                ms(metrics.copy),
                metrics.copied.per_second(now),
                metrics
                    .render_size
                    .map_or_else(|| "—".into(), |(w, h)| format!("{w}×{h}")),
                ms(metrics.synthesis),
                ms(metrics.draw),
                metrics.age.ms(),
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
                }
            ),
            cadence,
        )
    }

    pub(crate) fn log(&self, level: &str, event: &str, message: impl AsRef<str>) {
        diagnostics::event(level, event, Some(self.id), message);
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

    pub(crate) fn live_cost(&self) -> Option<(crate::gpu_cost::Cost, f32)> {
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
        Some((cost, report["source_hz"].as_f64().unwrap_or(60.) as f32))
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
        let mut side = self.side.lock().unwrap();
        *side = Side::default();
        self.streams_dropped.fetch_add(1, Ordering::Release);
    }

    fn set_gpu_priority(&self, runtime: &Runtime) {
        let generation = self.generation();
        let realtime = generation.warp_only() || generation.gpu_priority == GpuPriority::Realtime;
        self.apply_gpu_priority(runtime, Some(realtime));
    }

    fn release_gpu_priority(&self, runtime: &Runtime) {
        self.apply_gpu_priority(runtime, None);
    }

    fn apply_gpu_priority(&self, runtime: &Runtime, wish: Option<bool>) {
        let applied = {
            let mut wishes = GPU_PRIORITY_WISHES.lock().unwrap();
            wishes.retain(|&(id, _)| id != self.id);
            wishes.extend(wish.map(|realtime| (self.id, realtime)));
            process_gpu_priority(&wishes)
                .map(|realtime| (realtime, runtime.set_gpu_priority(realtime)))
        };
        match applied {
            Some((realtime, Ok(true))) => self.log(
                "info",
                "gpu.priority",
                if realtime { "Realtime" } else { "Normal" },
            ),
            Some((_, Ok(false))) => self.log("warn", "gpu.priority_failed", "not on this system"),
            Some((_, Err(error))) => {
                self.log("warn", "gpu.priority_failed", format!("{error:#}"));
            }
            None => {}
        }
    }

    fn interpolate(&self, engine: &EngineInstallation) -> anyhow::Result<()> {
        let runtime = {
            let _gpu = GENERATION.lock();
            Runtime::shared(&engine.root, crate::adapters::capture())?
        };
        self.log("info", "engine.ready", &runtime.info);
        let mut worker = Worker {
            shared: self,
            runtime,
            previous_slot: None,
            times: VecDeque::new(),
            held: VecDeque::new(),
            outputs_failed: false,
            calibration_read: Instant::now(),
            classifying: None,
            gpu_seen: (0, 0),
        };
        self.set_gpu_priority(&worker.runtime);
        if self.generation().warp_only() {
            self.state.lock().unwrap().warp_only = true;
        } else {
            self.new_playback(&worker.runtime)?;
        }

        if self.generation().camera_warp
            && let Err(error) = crate::mouse::listen()
        {
            self.log("warn", "warp.no_mouse", format!("{error:#}"));
        }
        while !self.stopped() {
            let (frame, requests, skipped) = {
                let mut state = self.state.lock().unwrap();
                let due = loop {
                    if self.stopped() {
                        return Ok(());
                    }
                    let due = worker.classifying.is_none() && !state.incoming.is_empty();
                    if due
                        || state.playback.as_ref().is_some_and(Playback::has_requests)
                        || self.frame_pool.asked()
                    {
                        break due;
                    }
                    if worker.classifying.is_some() {
                        state = self.work.wait_timeout(state, CLASSIFY_POLL).unwrap().0;
                        break false;
                    }
                    state = self.work.wait(state).unwrap();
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
            let step = worker.step(frame, requests, skipped);
            if step.is_err() && worker.runtime.lost() {
                Runtime::forget(&worker.runtime);
                self.lost.store(true, Ordering::Release);
                self.log(
                    "warn",
                    "engine.lost",
                    "the GPU device is lost: the session starts again",
                );
            }
            step?;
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
    calibration_read: Instant,
    classifying: Option<Arrival>,
    gpu_seen: (u64, u64),
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.shared.release_gpu_priority(&self.runtime);
    }
}

struct Arrival {
    frame: Picture,
    skipped: u32,
    slot: u32,
}

const CLASSIFY_POLL: Duration = Duration::from_millis(1);

pub(crate) fn supported((width, height): (u32, u32)) -> bool {
    width >= 64 && height >= 64
}

impl Worker<'_> {
    fn step(
        &mut self,
        frame: Option<Picture>,
        requests: Vec<Request>,
        skipped: u32,
    ) -> anyhow::Result<()> {
        self.supply_frames()?;
        self.classified()?;
        self.serve(requests)?;
        match frame {
            Some(frame) => self.source(frame, skipped),
            None => Ok(()),
        }
    }

    fn source(&mut self, frame: Picture, skipped: u32) -> anyhow::Result<()> {
        let size = (frame.width, frame.height);
        if !supported(size) {
            return Ok(());
        }
        if self.shared.rebuild.swap(false, Ordering::AcqRel) {
            self.rebuild(&frame)?;
        }
        let (slot, classifying) = {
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
                return self.push_for_warp(&mut side, slot, frame);
            }
            let stream = side.stream.as_mut().unwrap();
            let classifying = match self.previous_slot {
                Some(previous) => stream.classify_begin(previous, slot)?,
                None => false,
            };
            (slot, classifying)
        };
        let arrival = Arrival {
            frame,
            skipped,
            slot,
        };
        if classifying {
            self.classifying = Some(arrival);
            return Ok(());
        }
        self.announce(arrival, None)
    }

    fn classified(&mut self) -> anyhow::Result<()> {
        if self.classifying.is_none() {
            return Ok(());
        }
        let class = {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            let Some(stream) = side.stream.as_mut() else {
                return Ok(());
            };
            stream.classified()?
        };
        match (class, self.classifying.take()) {
            (Some(class), Some(arrival)) => self.announce(arrival, Some(class)),
            (_, arrival) => {
                self.classifying = arrival;
                Ok(())
            }
        }
    }

    fn announce(&mut self, arrival: Arrival, class: Option<Classification>) -> anyhow::Result<()> {
        let Arrival {
            frame,
            skipped,
            slot,
        } = arrival;
        let arrived = frame.arrived;
        if self.shared.video_started.swap(false, Ordering::AcqRel) {
            // A new pacer: one that is reset keeps the rate it measured, and the pause before the video as an interval
            // of it is up to 750 ms of delay, which shrink by 60 ms a second.
            self.shared.new_playback(&self.runtime)?;
        }
        let (id, requests, wants_pair) = {
            let mut state = self.shared.state.lock().unwrap();
            let Some(playback) = state.playback.as_mut() else {
                return Ok(());
            };
            playback.source(
                Instant::now(),
                frame,
                arrived,
                class.map_or(0, |class| class.kind),
                class.map(|class| class.motion),
                skipped,
            )?
        };
        self.serve(requests)?;

        let costs = {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            if self.shared.generation().camera_warp
                && let Some(target) = self.shared.target
            {
                side.feed_mouse(target)?;
            }
            let stream = side.stream.as_mut().unwrap();
            stream.push(slot, host_ms(arrived), !wants_pair)?;
            let costs = self.gpu_costs(stream)?;
            if self.shared.generation().camera_warp
                && self.calibration_read.elapsed() >= Duration::from_millis(250)
            {
                self.calibration_read = Instant::now();
                let calibration = side
                    .stream
                    .as_ref()
                    .and_then(|stream| calibration(&stream.report()));
                drop(side);
                self.shared.state.lock().unwrap().metrics.calibration = calibration;
            }
            costs
        };
        self.note_costs(costs)?;
        let mut state = self.shared.state.lock().unwrap();
        if wants_pair {
            state.metrics.pairs.record(Instant::now());
        }
        if let Some(recorder) = &self.shared.recorder {
            recorder.note(Moment::Source {
                id,
                kind: class.map_or(0, |class| class.kind),
                motion: class.map(|class| class.motion),
                skipped,
                pair_ms: costs.0.map(|ms| ms as f32),
            });
        }
        if let Some(playback) = state.playback.as_mut() {
            playback.pushed(id);
            if wants_pair {
                playback.pair_ready(Instant::now())?;
            }
        }
        self.previous_slot = Some(slot);
        self.times.push_back(arrived);
        if self.times.len() > 3 {
            self.times.pop_front();
        }
        Ok(())
    }

    fn gpu_costs(&mut self, stream: &mut Stream) -> anyhow::Result<(Option<f64>, Option<f64>)> {
        let times = stream.gpu_times()?;
        let (pairs, mids) = std::mem::replace(&mut self.gpu_seen, (times.pairs, times.mids));
        Ok((
            (times.pairs > pairs).then_some(times.pair_ms),
            (times.mids > mids).then_some(times.mid_ms),
        ))
    }

    fn note_costs(&self, (pair_ms, mid_ms): (Option<f64>, Option<f64>)) -> anyhow::Result<()> {
        if pair_ms.is_none() && mid_ms.is_none() {
            return Ok(());
        }
        let mut state = self.shared.state.lock().unwrap();
        if let Some(ms) = mid_ms {
            state.metrics.synthesis = Duration::from_secs_f64(ms / 1000.0);
        }
        match state.playback.as_mut() {
            Some(playback) => playback.gpu_costs(Instant::now(), pair_ms, mid_ms),
            None => Ok(()),
        }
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

    fn push_for_warp(&mut self, side: &mut Side, slot: u32, frame: Picture) -> anyhow::Result<()> {
        if let Some(target) = self.shared.target {
            side.feed_mouse(target)?;
        }
        side.stream
            .as_mut()
            .unwrap()
            .push(slot, host_ms(frame.arrived), true)?;
        let calibration =
            (self.calibration_read.elapsed() >= Duration::from_millis(250)).then(|| {
                self.calibration_read = Instant::now();
                side.stream
                    .as_ref()
                    .and_then(|stream| calibration(&stream.report()))
            });
        let mut state = self.shared.state.lock().unwrap();
        state.metrics.pairs.record(Instant::now());
        if let Some(calibration) = calibration {
            state.metrics.calibration = calibration;
        }
        state.pushed = Some(frame);
        self.previous_slot = Some(slot);
        Ok(())
    }

    fn drop_stream(&mut self, side: &mut Side) {
        *side = Side::default();
        self.shared.streams_dropped.fetch_add(1, Ordering::Release);
        self.classifying = None;
        self.gpu_seen = (0, 0);
        self.previous_slot = None;
        self.times.clear();
        self.held.clear();
    }

    fn new_stream(
        &mut self,
        side: &mut Side,
        size: (u32, u32),
        device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
        warm: bool,
    ) -> anyhow::Result<()> {
        self.drop_stream(side);
        let (generation, content, pace) = (
            self.shared.generation(),
            self.shared.content(),
            self.shared.pace(),
        );
        let make = |generation: &Generation| -> anyhow::Result<Stream> {
            let mut stream = Stream::paced(self.runtime.clone(), size, generation, content, pace)?;
            if warm {
                stream.warm_up()?;
            }
            Ok(stream)
        };
        let stream = match make(&generation) {
            Ok(stream) => stream,
            Err(refused) => {
                let lighter = Generation {
                    quality: Quality::Fast,
                    model: Model::Auto,
                    ..generation
                };
                if lighter == generation {
                    return Err(refused);
                }
                self.shared
                    .log("warn", "stream.lighter", format!("{refused:#}"));
                make(&lighter).map_err(|_| refused)?
            }
        };
        self.shared.mask_crosshair(&stream)?;
        if warm {
            self.note_stream(&stream);
        }
        side.stream = Some(stream);
        self.shared.warp_failed.store(false, Ordering::Release);
        if !self.outputs_failed && std::env::var_os("FLYHIGHSCALING_DOWNLOAD_FRAMES").is_none() {
            match Outputs::new(&self.runtime, size, device) {
                Ok(outputs) => {
                    side.outputs = Some(outputs);
                    if warm {
                        self.fill_outputs(side);
                    }
                }
                Err(error) => {
                    self.shared.log(
                        "warn",
                        "generation.outputs_unavailable",
                        format!("{error:#}"),
                    );
                    self.outputs_failed = true;
                }
            }
        }
        let mut state = self.shared.state.lock().unwrap();
        if let Some(playback) = state.playback.as_mut() {
            playback.reset(Instant::now())?;
        }
        state.metrics.render_size = Some(size);
        Ok(())
    }

    fn fill_outputs(&self, side: &mut Side) {
        let (Some(stream), Some(outputs)) = (side.stream.as_mut(), side.outputs.as_mut()) else {
            return;
        };
        if let Err(error) = outputs.fill(stream, outputs_at_start(&self.shared.generation())) {
            self.shared
                .log("warn", "generation.outputs_short", format!("{error:#}"));
        }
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

    fn import(&self, side: &mut Side, frame: &GpuFrame) {
        if side.no_import {
            return;
        }
        match side.stream.as_mut().unwrap().import_d3d11(frame.handle()) {
            Ok(slot) => {
                side.imported.insert(frame.id, slot);
            }
            Err(error) => {
                side.no_import = true;
                self.shared.through_memory.store(true, Ordering::Relaxed);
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
        let (first, limit) = if self.shared.content() == Content::Game {
            GAME_FRAMES
        } else {
            VIDEO_FRAMES
        };
        let _gpu = GENERATION.lock();
        let mut guard = self.shared.side.lock().unwrap();
        let side = &mut *guard;
        let have = self
            .shared
            .frame_pool
            .keep_only(&wanted.device, wanted.size);
        let fresh = have == 0;
        if fresh {
            let capture = crate::adapters::of_device(&wanted.device);
            let runtime = Runtime::shared(self.runtime.root(), capture)?;
            if !Arc::ptr_eq(&runtime, &self.runtime) {
                self.shared.log(
                    "info",
                    "engine.moved",
                    format!("to the capture's GPU: {}", runtime.info),
                );
                self.runtime = runtime;
            }
        }
        let count = if fresh {
            self.new_stream(side, wanted.size, Some(&wanted.device), false)?;
            first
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
            side.stream.as_mut().unwrap().warm_up()?;
            self.note_stream(side.stream.as_ref().unwrap());
            self.fill_outputs(side);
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
        let Some((out, frame)) = outputs.take(stream)? else {
            return Ok(Queued::NotWritten);
        };
        if !stream.generate_into(t, out)? {
            return Ok(Queued::NotWritten);
        }
        let held = stream.held_output(out);
        Ok(Queued::Sent {
            frame,
            held,
            mark: outputs.mark()?,
        })
    }

    fn serve(&mut self, requests: Vec<Request>) -> anyhow::Result<()> {
        let wanted: Vec<Request> = {
            let mut state = self.shared.state.lock().unwrap();
            let Some(playback) = state.playback.as_mut() else {
                return Ok(());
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
            return Ok(());
        }
        let back = usize::from(self.shared.content() != Content::Game);
        let at = |from_end: usize| {
            self.times
                .len()
                .checked_sub(from_end + back)
                .and_then(|index| self.times.get(index).copied())
        };
        let pair = (at(2), at(1));
        let mut failed = None;
        let (made, waiter, (width, height), costs) = {
            let _gpu = GENERATION.lock();
            let mut side = self.shared.side.lock().unwrap();
            let Some(size) = side.stream.as_ref().map(|stream| stream.size) else {
                let mut state = self.shared.state.lock().unwrap();
                if let Some(playback) = state.playback.as_mut() {
                    wanted.iter().for_each(|request| playback.dismiss(request));
                }
                return Ok(());
            };
            let mut made = Vec::with_capacity(wanted.len());
            for request in &wanted {
                let queued = match self.queue(&mut side, request.t) {
                    Ok(queued) => queued,
                    Err(error) => {
                        self.shared
                            .log("warn", "generation.outputs_failed", format!("{error:#}"));
                        side.outputs = None;
                        self.outputs_failed = true;
                        Queued::NoTexture
                    }
                };
                made.push(match queued {
                    Queued::NoTexture => Made::Done(
                        keep_first_error(&mut failed, self.download(&mut side, request.t))
                            .flatten(),
                    ),
                    Queued::NotWritten => Made::Done(None),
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
            let costs = self.gpu_costs(side.stream.as_mut().unwrap());
            let costs = keep_first_error(&mut failed, costs).unwrap_or_default();
            (made, waiter, size, costs)
        };
        // The fence passes marks in order: after a failed wait the later ones cannot be ready.
        let mut fence_dead = false;
        for (request, made) in wanted.iter().zip(made) {
            let generated = match made {
                Made::Queued(Queued::Sent { frame, held, mark }) if !fence_dead => {
                    match waiter.as_ref().map(|waiter| waiter.wait(mark)) {
                        Some(Ok(())) => Some((Pixels::Gpu(frame), held)),
                        Some(Err(error)) => {
                            self.shared
                                .log("warn", "generation.wait_failed", format!("{error:#}"));
                            fence_dead = true;
                            None
                        }
                        None => None,
                    }
                }
                Made::Queued(_) => None,
                Made::Done(generated) => generated,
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
                state.metrics.completed.record(now);
            }
            if let Some(playback) = state.playback.as_mut() {
                let answered = playback.answer(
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
                );
                keep_first_error(&mut failed, answered);
            }
            drop(state);
            self.shared.generated_signal.set();
        }
        keep_first_error(&mut failed, self.note_costs(costs));
        failed.map_or(Ok(()), Err)
    }
}

fn outputs_at_start(generation: &Generation) -> usize {
    if generation.warp_only() {
        return 2;
    }
    generation.factor_ceiling() as usize + 4 + if generation.camera_warp { 2 } else { 0 }
}

fn keep_first_error<T>(failed: &mut Option<anyhow::Error>, result: anyhow::Result<T>) -> Option<T> {
    result
        .map_err(|error| {
            failed.get_or_insert(error);
        })
        .ok()
}

enum Queued {
    Sent {
        frame: Arc<GpuFrame>,
        held: Option<Held>,
        mark: u64,
    },
    NotWritten,
    NoTexture,
}

enum Made {
    Queued(Queued),
    Done(Option<(Pixels, Option<Held>)>),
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Polling {
    pub gap: Option<Duration>,
    pub steady: u32,
}

impl Polling {
    fn pack(self) -> u64 {
        let gap = self.gap.map_or(0, |gap| gap.as_micros() as u64 + 1);
        (gap << 8) | u64::from(self.steady.min(255))
    }

    fn unpack(packed: u64) -> Self {
        Self {
            gap: (packed >> 8).checked_sub(1).map(Duration::from_micros),
            steady: (packed & 255) as u32,
        }
    }
}

fn whole_factor(
    generation: &Generation,
    source_hz: f64,
    display_hz: f64,
    direct: bool,
    held: Option<u32>,
) -> Option<u32> {
    let most = match generation.rate {
        OutputRate::Auto => generation.max_factor,
        OutputRate::Multiplier => generation.factor,
        OutputRate::Display | OutputRate::Fps | OutputRate::Warp => return None,
    };
    let fixed = generation.rate == OutputRate::Multiplier;
    let ideal = display_hz / source_hz;
    let factor = if fixed && !generation.limit_to_display {
        most
    } else {
        match held.map(f64::from) {
            Some(held) if ideal >= held - 0.25 && ideal < held + 1. => held,
            Some(_) => (ideal + 0.1).floor(),
            None => (ideal + 0.25).floor(),
        }
        .clamp(1., f64::from(most)) as u32
    };
    if direct {
        return Some(factor);
    }
    let fits = |factor: &u32| {
        let share = if held.is_some_and(|held| *factor <= held) {
            0.95
        } else {
            0.85
        };
        source_hz * f64::from(*factor) <= display_hz * share
    };
    let least = if fixed { factor } else { factor.min(2) };
    (least..=factor).rev().find(fits)
}

fn pacer_options(
    mut options: PacerOptions,
    generation: &Generation,
    content: Content,
    polling: Polling,
) -> PacerOptions {
    options.low_latency = u32::from(content == Content::Game);
    options.uneven_source = u32::from(content == Content::Game && generation.even_pacing);
    options.timestamps = options.uneven_source;
    options.spread = if content == Content::Game {
        if generation.spread == 0 && polling.steady >= 2 {
            STEADY_SPREAD
        } else {
            generation.spread(polling.gap.is_some())
        }
    } else {
        1.
    };
    if content == Content::Game {
        options.delay_floor_ms = START_DELAY_MS;
        options.pair_cost_seed_ms = PAIR_COST_GUESS_MS;
        options.mid_cost_seed_ms = MID_COST_GUESS_MS;
    }
    options.min_present_interval_ms = polling.gap.map_or(0., |gap| gap.as_secs_f64() * 1000.);
    options.lookahead = u32::from(content != Content::Game);
    options.mode = match generation.rate {
        OutputRate::Auto => 0,
        OutputRate::Multiplier => 1,
        OutputRate::Display => 2,
        OutputRate::Fps => 3,
        OutputRate::Warp => 0,
    };
    options.max_factor = generation.max_factor;
    options.factor = generation.factor;
    if matches!(generation.rate, OutputRate::Auto | OutputRate::Multiplier) && polling.steady >= 2 {
        (options.mode, options.factor) = (1, polling.steady);
    }
    options.target_fps = f64::from(generation.fps);
    options.limit_to_display = u32::from(generation.limit_to_display);
    options.compute_budget = match generation.gpu_limit {
        0 => FLYHIGH_COMPUTE_BUDGET,
        percent => f64::from(percent) / 100.,
    };
    options
}

const FLYHIGH_COMPUTE_BUDGET: f64 = 0.9;
const STEADY_SPREAD: f64 = 0.85;
const START_DELAY_MS: f64 = 10.;
const PAIR_COST_GUESS_MS: f64 = 2.;
const MID_COST_GUESS_MS: f64 = 1.;

pub(crate) struct Session {
    shared: Arc<Shared>,
    supervisor: thread::JoinHandle<()>,
}

impl Session {
    pub(crate) fn start(
        target: Target,
        preview: bool,
        tearing: bool,
        debug: Arc<AtomicBool>,
        engine: EngineInstallation,
        generation: Generation,
    ) -> Self {
        static SESSION_ID: AtomicU64 = AtomicU64::new(1);
        let id = SESSION_ID.fetch_add(1, Ordering::Relaxed);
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
        let shared = Arc::new(Shared {
            id,
            shows_pages: AtomicBool::new(crate::capture::shows_pages(target)),
            preview,
            zones,
            generation: Mutex::new(generation),
            state: Mutex::new(State {
                pacing: generation,
                ..State::default()
            }),
            target: Some(target),
            plays_video: crate::capture::plays_video(target),
            started: Some(Instant::now()),
            trace_folder: std::env::var_os("FLYHIGHSCALING_PACER_TRACE").map(Into::into),
            recorder: Recorder::start().map(Arc::new),
            ..Shared::default()
        });
        shared.log(
            "info",
            "session.started",
            format!(
                "{target:?}; FlyHigh {}; preview={preview}; tearing={tearing}",
                engine.version
            ),
        );
        crate::recording::write(
            shared.clone(),
            engine.version.clone(),
            serde_json::json!({
                "generation": generation,
                "preview": preview,
                "tearing": tearing,
                "uncapped": present::uncapped(),
            }),
        );
        let supervisor = shared.clone();

        let supervisor = thread::spawn(move || {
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
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                if let Err(error) = worker.interpolate(&engine) {
                    worker.fail("engine.failed", format!("{error:#}"));
                }
                worker.release_stream();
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

        Self { shared, supervisor }
    }

    /// The user has closed the preview window.
    pub(crate) fn preview_closed(&self) -> bool {
        self.shared.preview_closed.load(Ordering::Acquire)
    }

    pub(crate) fn lost(&self) -> bool {
        self.shared.lost.load(Ordering::Acquire)
    }

    pub(crate) fn ended(&self) -> bool {
        self.shared.stopped() || self.shared.failed()
    }

    pub(crate) fn finished(&self) -> bool {
        self.supervisor.is_finished()
    }

    pub(crate) fn stop(&self) {
        self.shared.stop();
    }

    pub(crate) fn showing_for(&self) -> Option<Duration> {
        let showing = !self.ended() && self.shared.state.lock().unwrap().latest.is_some();
        self.shared
            .started
            .filter(|_| showing)
            .map(|started| started.elapsed())
    }

    pub(crate) fn frame_rates(&self) -> Option<(u32, u32)> {
        let hz = self.shared.target.map_or(0, Target::refresh_hz);
        let state = self.shared.state.lock().unwrap();
        let now = Instant::now();
        let game = state.metrics.distinct.per_second(now).round() as u32;
        let drawn = state.metrics.rendered.per_second(now).round() as u32;
        let screen = if hz > 0 { drawn.min(hz) } else { drawn };
        (game > 0 && screen > 0).then_some((game, screen))
    }

    pub(crate) fn rebuild(&self, generation: Generation) {
        let generation = generation.for_session();
        *self.shared.generation.lock().unwrap() = generation;
        self.shared.state.lock().unwrap().pacing = generation;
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
        if let Some(playback) = state.playback.as_mut() {
            let polling = Polling::unpack(self.shared.polling.load(Ordering::Relaxed));
            let options = pacer_options(playback.pacer_options(), &generation, content, polling);
            playback.set_pacer_options(Instant::now(), &options)?;
        }
        state.pacing = generation;
        drop(state);
        self.shared.log(
            "info",
            "pacer.options",
            format!(
                "{:?}, up to x{}, x{}, {} fps, cap at refresh {}",
                generation.rate,
                generation.max_factor,
                generation.factor,
                generation.fps,
                generation.limit_to_display
            ),
        );
        Ok(())
    }

    pub(crate) fn live_cost(&self) -> Option<(crate::gpu_cost::Cost, f32)> {
        self.shared.live_cost()
    }

    pub(crate) fn covered_by(&self) -> Vec<crate::present::cover::Program> {
        self.shared.cover.programs(Instant::now())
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
