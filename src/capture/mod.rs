use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use windows::Win32::{
    Foundation::{FILETIME, HANDLE, HWND, RECT},
    Graphics::{
        Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_STAGING, ID3D11DeviceContext, ID3D11Texture2D,
        },
        Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
    },
    System::Threading::{
        GetCurrentThread, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SetThreadPriority,
        THREAD_PRIORITY_HIGHEST,
    },
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsIconic, IsWindow},
};
use windows::core::{Owned, PWSTR};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl},
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        GraphicsCaptureItemType, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
    window::Window,
};

use crate::{
    adapters,
    crosshair::Watch,
    gpu_frames::{self, Accepted, AsyncSink, Frames, GpuFrame, Verdict},
    pacing::host_ms,
    session::{Pixels, Shared},
    source_clock::{Changed, SourceClock},
};
pub(crate) mod zone_gpu;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Target {
    Window(isize),
    Monitor(isize),
}

impl Target {
    pub(crate) fn refresh_hz(self) -> u32 {
        self.monitor()
            .and_then(|raw| Monitor::from_raw_hmonitor(raw as _).refresh_rate().ok())
            .unwrap_or_default()
    }
    /// The exact refresh period from the display path's rational
    /// rate (59.94 Hz is 60000/1001). `refresh_hz` floors that to
    /// 59, and a tearing grid paced at 59 Hz against a 59.94 Hz
    /// panel skips a refresh about every 1.1 s. None on any
    /// failure; the caller falls back to the integer rate.
    pub(crate) fn refresh_period(self) -> Option<Duration> {
        use windows::Win32::Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
            DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QueryDisplayConfig,
        };
        let name = Monitor::from_raw_hmonitor(self.monitor()? as _)
            .device_name()
            .ok()?;
        let (mut path_count, mut mode_count) = (0, 0);
        unsafe {
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
                .is_err()
            {
                return None;
            }
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        unsafe {
            if QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
            .is_err()
            {
                return None;
            }
        }
        paths.truncate(path_count as usize);
        // Cloned displays share one source name across paths; the
        // first match wins.
        for path in &paths {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                viewGdiDeviceName: [0; 32],
            };
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
                continue;
            }
            let end = source
                .viewGdiDeviceName
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(source.viewGdiDeviceName.len());
            if source.viewGdiDeviceName[..end]
                .iter()
                .copied()
                .eq(name.encode_utf16())
            {
                let rate = path.targetInfo.refreshRate;
                return rational_period(rate.Numerator, rate.Denominator);
            }
        }
        None
    }
    pub(crate) fn monitor(self) -> Option<isize> {
        match self {
            Self::Window(raw) => Window::from_raw_hwnd(raw as _)
                .monitor()
                .map(|m| m.as_raw_hmonitor() as isize),
            Self::Monitor(raw) => Some(raw),
        }
    }
    pub(crate) fn fills_monitor(self) -> bool {
        let Self::Window(_) = self else {
            return false;
        };
        let (Some(window), Some(monitor)) = (
            self.bounds(),
            self.monitor()
                .and_then(|monitor| Self::Monitor(monitor).bounds()),
        ) else {
            return false;
        };
        window.left <= monitor.left
            && window.top <= monitor.top
            && window.right >= monitor.right
            && window.bottom >= monitor.bottom
    }

    pub(crate) fn bounds(self) -> Option<RECT> {
        unsafe {
            match self {
                Self::Monitor(raw) => {
                    let mut info = MONITORINFO {
                        cbSize: size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    GetMonitorInfoW(HMONITOR(raw as _), &mut info)
                        .as_bool()
                        .then_some(info.rcMonitor)
                }
                Self::Window(raw) => {
                    let window = HWND(raw as _);
                    if !IsWindow(Some(window)).as_bool() || IsIconic(window).as_bool() {
                        return None;
                    }
                    let mut rect = RECT::default();
                    let extended = DwmGetWindowAttribute(
                        window,
                        DWMWA_EXTENDED_FRAME_BOUNDS,
                        (&raw mut rect).cast(),
                        size_of::<RECT>() as u32,
                    );
                    (extended.is_ok() || GetWindowRect(window, &mut rect).is_ok()).then_some(rect)
                }
            }
        }
    }

    pub(crate) fn start(
        self,
        shared: Arc<Shared>,
    ) -> Result<CaptureControl<Receiver, anyhow::Error>> {
        match self {
            Self::Window(raw) => start_capture(Window::from_raw_hwnd(raw as _), shared),
            Self::Monitor(raw) => start_capture(Monitor::from_raw_hmonitor(raw as _), shared),
        }
    }
}

/// Period of a rational refresh rate, or None when the rational
/// cannot be a real display mode (10..2000 Hz).
fn rational_period(numerator: u32, denominator: u32) -> Option<Duration> {
    if numerator == 0 || denominator == 0 {
        return None;
    }
    let nanos = u128::from(denominator) * 1_000_000_000 / u128::from(numerator);
    (500_000..=100_000_000)
        .contains(&nanos)
        .then(|| Duration::from_nanos(nanos as u64))
}

/// The exact period when known, else the integer rate. The 30 Hz
/// floor guards a failed or bogus integer query; an exact period
/// is already validated, so it wins even below the floor.
pub(crate) fn period_or(exact: Option<Duration>, hz: u32) -> Duration {
    exact.unwrap_or_else(|| Duration::from_secs_f64(1.0 / f64::from(hz.max(30))))
}

pub(crate) struct Source {
    pub(crate) target: Target,
    pub(crate) label: String,
    pub(crate) application: String,
    pub(crate) monitor_key: Option<String>,
}

pub(crate) fn windows() -> Result<Vec<Source>> {
    let mut sources: Vec<_> = Window::enumerate()?
        .into_iter()
        .filter_map(|window| {
            let process_id = window.process_id().ok()?;
            if process_id == std::process::id() {
                return None;
            }
            let application = application_path(process_id)?;
            let label = window.title().ok()?;
            (!label.trim().is_empty()).then_some(Source {
                target: Target::Window(window.as_raw_hwnd() as isize),
                label,
                application,
                monitor_key: None,
            })
        })
        .collect();
    sources.sort_by_cached_key(|source| source.label.to_lowercase());
    Ok(sources)
}

pub(crate) fn monitors() -> Result<Vec<Source>> {
    let sources = Monitor::enumerate()?
        .into_iter()
        .enumerate()
        .map(|(index, monitor)| {
            let name = monitor.name().unwrap_or_else(|_| "Display".into());
            let width = monitor.width().unwrap_or_default();
            let height = monitor.height().unwrap_or_default();
            Source {
                target: Target::Monitor(monitor.as_raw_hmonitor() as isize),
                label: format!("{}   {name}   {width} × {height}", index + 1),
                application: String::new(),
                monitor_key: monitor_key(&monitor),
            }
        })
        .collect();
    Ok(sources)
}

fn monitor_key(monitor: &Monitor) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW,
    };
    use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
    use windows::core::{HSTRING, PCWSTR};
    let name = monitor.device_name().ok()?;
    let device = HSTRING::from(&name);
    let mut child = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    for i in 0.. {
        if !unsafe {
            EnumDisplayDevicesW(
                PCWSTR(device.as_ptr()),
                i,
                &mut child,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        }
        .as_bool()
        {
            break;
        }
        if child.StateFlags.contains(DISPLAY_DEVICE_ACTIVE) {
            let end = child
                .DeviceID
                .iter()
                .position(|&x| x == 0)
                .unwrap_or(child.DeviceID.len());
            if end > 0 {
                return Some(String::from_utf16_lossy(&child.DeviceID[..end]).to_lowercase());
            }
        }
    }
    Some(format!("gdi:{}", name.to_lowercase()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppRule {
    pub key: String,
    exe: String,
    title: Option<String>,
}

impl AppRule {
    pub(crate) fn new(key: &str, title: Option<&str>) -> Self {
        Self {
            key: key.to_owned(),
            exe: exe_name(key),
            title: title
                .map(|title| title.trim().to_lowercase())
                .filter(|title| !title.is_empty()),
        }
    }

    pub(crate) fn matches(&self, process_path: &str, title: &str) -> bool {
        self.matches_parts(&exe_name(process_path), &title.trim().to_lowercase())
    }

    /// `matches` with the per-window parts already computed, so
    /// checking every rule against a window allocates neither the
    /// exe name nor the lowered title per rule. `title` is the
    /// trimmed, lowered window title.
    fn matches_parts(&self, exe: &str, title: &str) -> bool {
        exe == self.exe
            && self
                .title
                .as_ref()
                .is_none_or(|wanted| title == wanted.as_str())
    }
}

pub(crate) fn exe_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(
        || path.to_lowercase(),
        |name| name.to_string_lossy().to_lowercase(),
    )
}

pub(crate) fn application_targets(rules: &[AppRule]) -> HashMap<Target, String> {
    if rules.is_empty() {
        return HashMap::new();
    }
    let foreground = unsafe { GetForegroundWindow().0 };
    let mut windows = Window::enumerate().unwrap_or_default();
    windows.sort_by_key(|window| window.as_raw_hwnd() != foreground);
    let mut screens = HashSet::new();
    let mut applications = HashMap::new();
    let mut paths = HashMap::new();
    // Titles are only fetched when a rule actually matches on one;
    // the common exe-only rules never pay for the string.
    let titled = rules.iter().any(|rule| rule.title.is_some());
    for window in windows {
        let Some(monitor) = window.monitor() else {
            continue;
        };
        let monitor = monitor.as_raw_hmonitor() as isize;
        if screens.contains(&monitor) {
            continue;
        }
        let Ok(process_id) = window.process_id() else {
            continue;
        };
        if process_id == std::process::id() {
            continue;
        }
        let Some(path) = paths
            .entry(process_id)
            .or_insert_with(|| application_path_cached(process_id))
            .clone()
        else {
            continue;
        };
        let exe = exe_name(&path);
        let title = if titled {
            window.title().unwrap_or_default().trim().to_lowercase()
        } else {
            String::new()
        };
        let Some(rule) = rules
            .iter()
            .filter(|rule| rule.matches_parts(&exe, &title))
            .max_by_key(|rule| rule.title.is_some())
        else {
            continue;
        };
        let target = Target::Window(window.as_raw_hwnd() as isize);
        if target.bounds().is_some() {
            screens.insert(monitor);
            applications.insert(target, rule.key.clone());
        }
    }
    // Keep the path cache to processes that still have a window on
    // an unclaimed screen; anything else is re-queried if it returns.
    PATH_CACHE
        .lock()
        .unwrap()
        .retain(|process_id, _| paths.contains_key(process_id));
    applications
}
const PLAYERS: &[&str] = &[
    "chrome.exe",
    "chromium.exe",
    "msedge.exe",
    "firefox.exe",
    "librewolf.exe",
    "waterfox.exe",
    "floorp.exe",
    "zen.exe",
    "opera.exe",
    "brave.exe",
    "vivaldi.exe",
    "thorium.exe",
    "arc.exe",
    "browser.exe",
    "vlc.exe",
    "mpv.exe",
    "mpvnet.exe",
    "smplayer.exe",
    "mpc-hc.exe",
    "mpc-hc64.exe",
    "mpc-be.exe",
    "mpc-be64.exe",
    "potplayer.exe",
    "potplayermini.exe",
    "potplayermini64.exe",
    "kmplayer.exe",
    "kmplayer64x.exe",
    "gom.exe",
    "wmplayer.exe",
    "microsoft.media.player.exe",
    "video.ui.exe",
    "kodi.exe",
    "plex.exe",
    "stremio.exe",
];

pub(crate) fn plays_video(target: Target) -> bool {
    let Target::Window(hwnd) = target else {
        return false;
    };
    let mut process_id = 0;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            HWND(hwnd as _),
            Some(&mut process_id),
        );
    }
    application_path(process_id).is_some_and(|path| is_player(&path))
}

fn is_player(path: &str) -> bool {
    PLAYERS.contains(&exe_name(path).as_str())
}

pub(crate) fn application_path(process_id: u32) -> Option<String> {
    let handle = unsafe {
        Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?)
    };
    query_path(*handle)
}

fn query_path(handle: HANDLE) -> Option<String> {
    // Paths are almost always far shorter than this; the old code
    // zeroed a 64 KiB heap buffer for every window on every
    // reconcile. Only a genuinely long path pays for the heap retry,
    // sized by what the first call says it needs.
    let mut stack = [0_u16; 1024];
    let mut length = stack.len() as u32;
    let queried = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(stack.as_mut_ptr()),
            &mut length,
        )
    };
    if queried.is_ok() {
        return Some(String::from_utf16_lossy(&stack[..length as usize]).to_lowercase());
    }
    if length as usize <= stack.len() {
        return None;
    }
    let mut heap = vec![0_u16; length as usize];
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(heap.as_mut_ptr()),
            &mut length,
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&heap[..length as usize]).to_lowercase())
}

struct CachedPath {
    /// Process creation time when the path was queried, so a reused
    /// pid is recognised as a different process at revalidation.
    created: u64,
    path: Option<Arc<str>>,
    checked: Instant,
}

/// Paths by pid for `application_targets`, which reconcile runs on
/// every UI tick while playback is on. Without this, each tick paid
/// an OpenProcess and a path query for every window. An entry is
/// trusted for a few seconds, then revalidated against the
/// process's creation time: a pid reused in the meantime is caught
/// there, and the worst case is matching the old program for the
/// rest of that window. A failed query is retried sooner, so a
/// program that becomes readable is picked up quickly.
static PATH_CACHE: std::sync::LazyLock<Mutex<HashMap<u32, CachedPath>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn application_path_cached(process_id: u32) -> Option<Arc<str>> {
    {
        let cache = PATH_CACHE.lock().unwrap();
        if let Some(entry) = cache.get(&process_id) {
            let trust = if entry.path.is_some() {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(500)
            };
            if entry.checked.elapsed() < trust {
                return entry.path.clone();
            }
        }
    }
    let handle = unsafe {
        Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?)
    };
    let mut created = FILETIME::default();
    let mut rest = [FILETIME::default(); 3];
    let created = unsafe {
        GetProcessTimes(
            *handle,
            &mut created,
            &mut rest[0],
            &mut rest[1],
            &mut rest[2],
        )
    }
    .map(|()| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    .unwrap_or(0);
    let mut cache = PATH_CACHE.lock().unwrap();
    if created != 0
        && let Some(entry) = cache.get_mut(&process_id)
        && entry.created == created
    {
        entry.checked = Instant::now();
        return entry.path.clone();
    }
    let path: Option<Arc<str>> = query_path(*handle).map(Arc::from);
    if created != 0 {
        cache.insert(
            process_id,
            CachedPath {
                created,
                path: path.clone(),
                checked: Instant::now(),
            },
        );
    }
    path
}

fn start_capture<T: TryInto<GraphicsCaptureItemType> + Clone + Send + 'static>(
    target: T,
    shared: Arc<Shared>,
) -> Result<CaptureControl<Receiver, anyhow::Error>> {
    // Windows 11 24H2 defaults a WGC session to a ~16.6 ms minimum update
    // interval: capture is capped near 60 fps whatever the game and monitor
    // do. Ask for 1 ms (the Chromium/OBS fix), falling back where the
    // property does not exist yet.
    let borderless = GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false);
    if !borderless {
        crate::diagnostics::event(
            "info",
            "capture.border",
            None,
            "this Windows always draws the capture border",
        );
    }
    // Most to least permissive; without border settings support the
    // WithoutBorder attempts would only repeat the Default ones.
    let attempts = [
        (
            DrawBorderSettings::WithoutBorder,
            MinimumUpdateIntervalSettings::Custom(Duration::from_millis(1)),
        ),
        (
            DrawBorderSettings::WithoutBorder,
            MinimumUpdateIntervalSettings::Default,
        ),
        (
            DrawBorderSettings::Default,
            MinimumUpdateIntervalSettings::Custom(Duration::from_millis(1)),
        ),
        (
            DrawBorderSettings::Default,
            MinimumUpdateIntervalSettings::Default,
        ),
    ];
    let mut last = None;
    for (attempt, (border, interval)) in attempts
        .into_iter()
        .filter(|(border, _)| borderless || *border == DrawBorderSettings::Default)
        .enumerate()
    {
        match start_capture_with(target.clone(), shared.clone(), border, interval) {
            Ok(control) => return Ok(control),
            Err(error) => {
                crate::diagnostics::event(
                    "warn",
                    "capture.start_retry",
                    None,
                    format!(
                        "attempt {attempt}, border {border:?}, interval {interval:?}: {error:#}"
                    ),
                );
                last = Some(error);
            }
        }
    }
    Err(last.expect("capture was attempted"))
}

fn start_capture_with<T: TryInto<GraphicsCaptureItemType> + Send + 'static>(
    target: T,
    shared: Arc<Shared>,
    border: DrawBorderSettings,
    interval: MinimumUpdateIntervalSettings,
) -> Result<CaptureControl<Receiver, anyhow::Error>> {
    let settings = Settings::new(
        target,
        CursorCaptureSettings::WithoutCursor,
        border,
        SecondaryWindowSettings::Default,
        interval,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        shared,
    );
    Receiver::start_free_threaded(settings).map_err(|error| anyhow::anyhow!("{error:?}"))
}

pub(crate) struct Receiver {
    frames: Option<Frames>,
    gpu_path: bool,
    /// `FLYHIGHSCALING_ASYNC_DEDUP=1`, read once here: queue the
    /// duplicate comparison and resolve it off the capture callback
    /// instead of blocking the callback on the flag readback.
    async_dedup: bool,
    sampler: Option<zone_gpu::Sampler>,
    gpu_failed: bool,
    /// Shared with the async sink: in async mode the resolver thread
    /// runs the counts check, the crosshair search and the recording
    /// note at delivery time, in submission order.
    sink: Arc<DedupSink>,
    shared: Arc<Shared>,
    staging: Option<(D3D11_TEXTURE2D_DESC, ID3D11Texture2D)>,
    last_zones: Option<Instant>,
    last_frame: Option<Instant>,
    previous: Arc<[u8]>,
}

struct Crosshair {
    watch: Option<Watch>,
    failed: bool,
}

/// The delivery side of a captured GPU frame, shared between the
/// capture callback (synchronous dedup) and the async resolver
/// thread. Everything here is behind a mutex because either thread
/// may run it, but only one of them ever does for a given capture:
/// the mode is fixed when the frames are created.
struct DedupSink {
    shared: Arc<Shared>,
    clock: Mutex<SourceClock>,
    crosshair: Mutex<Crosshair>,
    /// Sequence of the last frame handed to the session, for the
    /// recording's c lines that are not themselves new frames.
    last_sequence: Mutex<u64>,
}

impl DedupSink {
    fn note(&self, what: &'static str, composed: Instant, now: Instant) {
        if let Some(recorder) = self.shared.recorder() {
            let ms = |time: Duration| time.as_secs_f32() * 1000.;
            recorder.note(crate::recording::Moment::Captured {
                what,
                behind_ms: ms(now.saturating_duration_since(composed)),
                copy_ms: ms(now.elapsed()),
                sequence: *self.last_sequence.lock().unwrap(),
            });
        }
    }

    fn find_crosshair(&self, context: &ID3D11DeviceContext, picture: &GpuFrame, now: Instant) {
        let mut crosshair = self.crosshair.lock().unwrap();
        if crosshair.failed || !self.shared.protects_crosshair() {
            crosshair.watch = None;
            return;
        }
        let found = (|| {
            if !(crosshair.watch.as_ref()).is_some_and(|watch| watch.fits(picture)) {
                crosshair.watch = Some(Watch::new(picture)?);
            }
            let watch = crosshair.watch.as_mut().unwrap();
            watch.frame(context, picture, now)
        })();
        match found {
            Ok(Some(shape)) => self.shared.crosshair_found(shape),
            Ok(None) => {}
            Err(error) => {
                self.shared
                    .log("warn", "crosshair.failed", format!("{error:#}"));
                crosshair.failed = true;
            }
        }
    }
}

impl AsyncSink for DedupSink {
    fn counts(&self, composed: Instant, changed: &Changed) -> bool {
        // The frame's own composition time, not the resolve time: the
        // source clock's quiet escape must measure from when the
        // picture was composed, as the synchronous path does.
        self.clock.lock().unwrap().frame(host_ms(composed), changed)
    }

    fn delivered(
        &self,
        context: &ID3D11DeviceContext,
        verdict: Verdict,
        frame: &Arc<GpuFrame>,
        composed: Instant,
    ) {
        // The same order as the synchronous callback: the frame
        // enters the pipeline before the crosshair search and the
        // recording note, with its original composition time, so
        // sequence and pts are as if it had been delivered on
        // arrival. Only a new frame is searched for a crosshair.
        let now = Instant::now();
        let label = match verdict {
            Verdict::New => {
                let sequence = self.shared.capture(
                    frame.size.0,
                    frame.size.1,
                    composed,
                    Pixels::Gpu(frame.clone()),
                );
                *self.last_sequence.lock().unwrap() = sequence;
                self.find_crosshair(context, frame, now);
                "new"
            }
            Verdict::Repeat => "same",
            Verdict::Aside => "aside",
        };
        self.note(label, composed, now);
    }
}

impl GraphicsCaptureApiHandler for Receiver {
    type Flags = Arc<Shared>;
    type Error = anyhow::Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self> {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
        // Windows Capture made this device on the default adapter,
        // whatever GPU generation was told to use; note which one it
        // is so a mismatch is named instead of paid for silently.
        let shared = ctx.flags;
        shared.note_capture_adapter(adapters::device_adapter(&ctx.device));
        let sink = Arc::new(DedupSink {
            shared: shared.clone(),
            clock: Mutex::new(SourceClock::default()),
            crosshair: Mutex::new(Crosshair {
                watch: None,
                failed: false,
            }),
            last_sequence: Mutex::new(0),
        });
        Ok(Self {
            frames: None,
            gpu_path: std::env::var_os("FLYHIGHSCALING_CPU_CAPTURE").is_none(),
            async_dedup: std::env::var("FLYHIGHSCALING_ASYNC_DEDUP").as_deref() == Ok("1"),
            sampler: None,
            gpu_failed: false,
            sink,
            shared,
            staging: None,
            last_zones: None,
            last_frame: None,
            previous: Arc::from([]),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame<'_>,
        control: InternalCaptureControl,
    ) -> Result<()> {
        if self.shared.stopped() {
            if let Some(frames) = &mut self.frames {
                frames.shutdown_async(false);
            }
            control.stop();
            return Ok(());
        }
        let now = Instant::now();
        self.shared.capture_arrival(now);
        let composed = composition_time(frame, now);
        let observing = self.shared.zones.is_some();
        let fall_back = self
            .shared
            .zones
            .as_ref()
            .is_some_and(|o| o.enabled.load(std::sync::atomic::Ordering::Relaxed));
        let (width, height) = (frame.width(), frame.height());
        if self.gpu_path {
            let size = self.shared.render_size((width, height));
            if let Some(report) = self.shared.zones.as_ref().and_then(|zones| zones.report()) {
                self.sink.clock.lock().unwrap().report(&report);
            }
            match self.accept_gpu(frame, (width, height), size, composed) {
                Ok(accepted) => {
                    self.shared.readback_completed(now);
                    let label = match &accepted {
                        Accepted::New(_) => "new",
                        Accepted::Repeat => "same",
                        Accepted::Aside => "aside",
                        Accepted::Busy => "busy",
                        Accepted::Waiting => "waiting",
                        Accepted::Pending => "pending",
                    };
                    let pending = matches!(accepted, Accepted::Pending);
                    // The frame enters the pipeline before any side work
                    // (crosshair search, zone sampling, recording): the WGC
                    // pool holds one buffer, so every microsecond in this
                    // callback delays the next frame's delivery.
                    let mut new_frame = None;
                    match accepted {
                        Accepted::New(gpu) => {
                            new_frame = Some(gpu.clone());
                            let sequence =
                                self.shared
                                    .capture(size.0, size.1, composed, Pixels::Gpu(gpu));
                            *self.sink.last_sequence.lock().unwrap() = sequence;
                        }
                        // A pending verdict is delivered, noted and
                        // crosshair-searched by the resolver, in
                        // submission order; nothing to do here but
                        // return so the next frame can arrive.
                        Accepted::Repeat | Accepted::Aside | Accepted::Pending => {}
                        Accepted::Busy => self.shared.capture_busy(),
                        Accepted::Waiting => self.shared.frames_wanted(),
                    }
                    if let Some(gpu) = &new_frame {
                        self.sink.find_crosshair(frame.device_context(), gpu, now);
                    }
                    if !pending {
                        self.sink.note(label, composed, now);
                    }
                    if observing {
                        self.observe_zones(frame, now);
                    }
                    if !(fall_back && self.gpu_failed) {
                        return Ok(());
                    }
                }
                Err(error) => {
                    self.shared
                        .log("warn", "capture.gpu_fallback", format!("{error:#}"));
                    self.gpu_path = false;
                    if let Some(frames) = &mut self.frames {
                        // Pending GPU frames are still valid; deliver
                        // them in order before the CPU path takes over.
                        frames.shutdown_async(true);
                    }
                    self.frames = None;
                }
            }
        }
        if self
            .last_frame
            .is_some_and(|last| composed.saturating_duration_since(last) < Duration::from_millis(8))
        {
            return Ok(());
        }
        let pixels = self.read_pixels(frame)?;
        self.last_frame = Some(composed);
        self.shared.readback_completed(now);
        if let Some(observer) = &self.shared.zones
            && fall_back
            && self.gpu_failed
        {
            observer.offer(
                frame.timestamp().ok().map(|time| time.Duration),
                (width, height),
                false,
                now,
                pixels.clone(),
            );
        }
        if self.gpu_path {
            return Ok(());
        }
        if *self.previous == *pixels {
            if observing {
                self.observe_zones(frame, now);
            }
            return Ok(());
        }
        self.previous = pixels.clone();
        let mut rgba = pixels.to_vec();
        gpu_frames::swap_red_blue(&mut rgba);
        // As on the GPU path, the frame enters the pipeline before the
        // zone sampler queues its own work behind the next capture copy.
        self.shared
            .capture(width, height, composed, Pixels::Cpu(rgba.into()));
        if observing {
            self.observe_zones(frame, now);
        }
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        if let Some(frames) = &mut self.frames {
            frames.shutdown_async(false);
        }
        self.shared.stop();
        Ok(())
    }
}

impl Receiver {
    fn accept_gpu(
        &mut self,
        frame: &Frame<'_>,
        source_size: (u32, u32),
        size: (u32, u32),
        composed: Instant,
    ) -> Result<Accepted> {
        if self.frames.is_none() {
            let mut frames = Frames::new(frame.device())?;
            if self.async_dedup
                && let Err(error) = frames.enable_async(self.sink.clone())
            {
                // Async dedup is an optimisation, never a reason to
                // fall back to CPU capture: stay synchronous.
                self.shared.log(
                    "warn",
                    "capture.async_dedup_failed",
                    format!("{error:#}; staying synchronous"),
                );
                self.async_dedup = false;
            }
            self.frames = Some(frames);
        }
        let sink = self.sink.clone();
        self.frames.as_mut().unwrap().accept(
            frame.device_context(),
            frame.as_raw_texture(),
            source_size,
            size,
            &self.shared.frame_pool,
            composed,
            &mut |changed| sink.counts(composed, changed),
        )
    }

    fn observe_zones(&mut self, frame: &Frame<'_>, now: Instant) {
        if self.gpu_failed {
            return;
        }
        // Zone detection does not need every frame; sampling at display
        // rate only queues GPU work ahead of the next capture copy.
        if self
            .last_zones
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(16))
        {
            return;
        }
        self.last_zones = Some(now);
        if let Err(e) = self.observe_gpu(frame, now) {
            self.shared
                .log("warn", "zones.gpu_fallback", format!("{e:#}"));
            self.gpu_failed = true;
            self.sampler = None;
        }
    }

    fn observe_gpu(&mut self, frame: &Frame<'_>, now: Instant) -> Result<()> {
        let size = (frame.width(), frame.height());
        if self.sampler.as_ref().is_none_or(|s| s.size != size) {
            self.sampler = zone_gpu::Sampler::new(frame.device(), frame.desc())?;
        }
        if let (Some(sampler), Some(observer)) = (&mut self.sampler, &self.shared.zones) {
            sampler.sample(frame, now, observer)?;
        }
        Ok(())
    }
    fn read_pixels(&mut self, frame: &Frame<'_>) -> Result<Arc<[u8]>> {
        let desc = frame.desc();
        let size = (desc.Width, desc.Height, desc.Format);
        if self
            .staging
            .as_ref()
            .is_none_or(|(desc, _)| (desc.Width, desc.Height, desc.Format) != size)
        {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                BindFlags: 0,
                MiscFlags: 0,
                ..*desc
            };
            let mut texture = None;
            unsafe {
                frame
                    .device()
                    .CreateTexture2D(&staging_desc, None, Some(&mut texture))?
            };
            self.previous = Arc::from([]);
            self.staging = Some((
                staging_desc,
                texture.ok_or_else(|| anyhow::anyhow!("No capture staging texture"))?,
            ));
        }
        let texture = &self.staging.as_ref().unwrap().1;
        let context = frame.device_context();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let stride = frame.width() as usize * 4;
        let height = frame.height() as usize;
        anyhow::ensure!(stride > 0 && height > 0, "Empty capture frame");
        let mut pixels = Arc::<[u8]>::new_uninit_slice(stride * height);
        let destination = Arc::get_mut(&mut pixels).unwrap();
        unsafe {
            context.CopyResource(texture, frame.as_raw_texture());
            context.Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < stride {
                context.Unmap(texture, 0);
                anyhow::bail!("Invalid capture row pitch");
            }
            for (row, output) in destination.chunks_exact_mut(stride).enumerate() {
                let input = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(input, output.as_mut_ptr().cast(), stride);
            }
            context.Unmap(texture, 0);
            Ok(pixels.assume_init())
        }
    }
}

fn composition_time(frame: &Frame<'_>, now: Instant) -> Instant {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let Ok(composed) = frame.timestamp() else {
        return now;
    };
    // The QPC frequency never changes; query it once instead of per frame.
    static FREQUENCY: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut frequency = 0_i64;
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency
    });
    let mut counter = 0_i64;
    let counted = unsafe { QueryPerformanceCounter(&mut counter).is_ok() };
    if !counted || frequency <= 0 {
        return now;
    }
    let ticks = (i128::from(counter) * 10_000_000 / i128::from(frequency)) as i64;
    let age = ticks - composed.Duration;
    if (0..=1_000_000).contains(&age) {
        now.checked_sub(Duration::from_nanos(age as u64 * 100))
            .unwrap_or(now)
    } else if (-1_000_000..0).contains(&age) {
        now + Duration::from_nanos(age.unsigned_abs() * 100)
    } else {
        now
    }
}

#[cfg(test)]
mod tests;
