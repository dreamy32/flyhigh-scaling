use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::Result;
use windows::Win32::{
    Foundation::{FILETIME, HANDLE, HWND, MAX_PATH, RECT},
    Graphics::{
        Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_STAGING, ID3D11Texture2D,
        },
        Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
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
    crosshair::Watch,
    gpu_frames::{self, Accepted, Counts, Frames, GpuFrame},
    pacing::host_ms,
    session::{Pixels, Shared},
    source_clock::SourceClock,
    video_area::Part,
};
mod rhythm;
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

    pub(crate) fn refresh_period(self) -> Option<Duration> {
        use windows::Win32::Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO,
            DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        };
        let name = Monitor::from_raw_hmonitor(self.monitor()? as _)
            .device_name()
            .ok()?;
        let (mut path_count, mut mode_count) = (0, 0);
        let sized = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if sized.is_err() {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let queried = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if queried.is_err() {
            return None;
        }
        paths.truncate(path_count as usize);
        paths.iter().find_map(|path| {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;
            if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
                return None;
            }
            let gdi = &source.viewGdiDeviceName;
            let end = gdi.iter().position(|&unit| unit == 0).unwrap_or(gdi.len());
            if !gdi[..end].iter().copied().eq(name.encode_utf16()) {
                return None;
            }
            let rate = path.targetInfo.refreshRate;
            rational_period(rate.Numerator, rate.Denominator)
        })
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

    /// A window that fills its monitor without a frame, as browsers make it for a fullscreen video.
    pub(crate) fn fullscreen(self) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongPtrW, WS_CAPTION};
        let Self::Window(raw) = self else {
            return false;
        };
        let style = unsafe { GetWindowLongPtrW(HWND(raw as _), GWL_STYLE) } as u32;
        style & WS_CAPTION.0 != WS_CAPTION.0 && self.fills_monitor()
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

fn rational_period(numerator: u32, denominator: u32) -> Option<Duration> {
    let nanos = (u64::from(denominator) * 1_000_000_000).checked_div(u64::from(numerator))?;
    let period = Duration::from_nanos(nanos);
    (Duration::from_micros(500)..=Duration::from_millis(100))
        .contains(&period)
        .then_some(period)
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
        exe_name(process_path) == self.exe
            && self
                .title
                .as_ref()
                .is_none_or(|wanted| title.trim().to_lowercase() == *wanted)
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
    let mut known = KNOWN_PATHS.lock().unwrap();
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
            .or_insert_with(|| known_path(&mut known, process_id))
        else {
            continue;
        };
        let title = window.title().unwrap_or_default();
        let Some(rule) = rules
            .iter()
            .filter(|rule| rule.matches(path, &title))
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
    known.retain(|process_id, _| paths.contains_key(process_id));
    applications
}
const BROWSERS: &[&str] = &[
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
];

const PLAYERS: &[&str] = &[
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
    target_path(target).is_some_and(|path| is_player(&path))
}

/// A browser: its window shows a page, with or without a video.
pub(crate) fn shows_pages(target: Target) -> bool {
    target_path(target).is_some_and(|path| is_browser(&path))
}

fn target_path(target: Target) -> Option<String> {
    let Target::Window(hwnd) = target else {
        return None;
    };
    let mut process_id = 0;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            HWND(hwnd as _),
            Some(&mut process_id),
        );
    }
    application_path(process_id)
}

fn is_browser(path: &str) -> bool {
    BROWSERS.contains(&exe_name(path).as_str())
}

fn is_player(path: &str) -> bool {
    is_browser(path) || PLAYERS.contains(&exe_name(path).as_str())
}

pub(crate) fn application_path(process_id: u32) -> Option<String> {
    image_path(*open_process(process_id)?)
}

type KnownPaths = BTreeMap<u32, (u64, Option<String>)>;

static KNOWN_PATHS: Mutex<KnownPaths> = Mutex::new(BTreeMap::new());

fn known_path(known: &mut KnownPaths, process_id: u32) -> Option<String> {
    let process = open_process(process_id)?;
    let Some(created) = creation_time(*process) else {
        return image_path(*process);
    };
    if let Some((at, path)) = known.get(&process_id)
        && *at == created
    {
        return path.clone();
    }
    let path = image_path(*process);
    known.insert(process_id, (created, path.clone()));
    path
}

fn open_process(process_id: u32) -> Option<Owned<HANDLE>> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) };
    process.ok().map(|process| unsafe { Owned::new(process) })
}

fn creation_time(process: HANDLE) -> Option<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn image_path(process: HANDLE) -> Option<String> {
    let query = |buffer: &mut [u16]| {
        let mut length = buffer.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        }
        .ok()
        .map(|()| String::from_utf16_lossy(&buffer[..length as usize]).to_lowercase())
    };
    query(&mut [0; MAX_PATH as usize]).or_else(|| query(&mut vec![0; 32_768]))
}

fn start_capture<T: TryInto<GraphicsCaptureItemType> + Clone + Send + 'static>(
    target: T,
    shared: Arc<Shared>,
) -> Result<CaptureControl<Receiver, anyhow::Error>> {
    // By default Windows 11 24H2 delivers a capture at about 60 frames a second at most.
    let interval = if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
        MinimumUpdateIntervalSettings::Custom(Duration::from_millis(1))
    } else {
        MinimumUpdateIntervalSettings::Default
    };
    if !GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
        crate::diagnostics::event(
            "info",
            "capture.border",
            None,
            "this Windows always draws the capture border",
        );
    } else {
        match start_capture_with(
            target.clone(),
            shared.clone(),
            DrawBorderSettings::WithoutBorder,
            interval,
        ) {
            Ok(control) => return Ok(control),
            Err(error) => crate::diagnostics::event(
                "warn",
                "capture.border",
                None,
                format!("capturing with the border, hiding it failed: {error:#}"),
            ),
        }
    }
    start_capture_with(target, shared, DrawBorderSettings::Default, interval)
}

/// The rectangles of the window that were painted since the capture before, where Windows tells them.
fn painted(frame: &Frame<'_>, of: (u32, u32)) -> Vec<Part> {
    let Ok(regions) = frame.dirty_regions() else {
        return Vec::new();
    };
    let within = |from: i32, length: i32, size: u32| {
        let size = i64::from(size);
        let from = i64::from(from);
        let to = from + i64::from(length);
        (from.clamp(0, size) as u32, to.clamp(0, size) as u32)
    };
    regions
        .iter()
        .map(|region| {
            let (left, right) = within(region.x, region.width, of.0);
            let (top, bottom) = within(region.y, region.height, of.1);
            Part {
                left,
                top,
                right,
                bottom,
                of,
            }
        })
        .filter(|part| part.left < part.right && part.top < part.bottom)
        .collect()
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
        if shared.follows_video()
            && GraphicsCaptureApi::is_dirty_region_supported().unwrap_or(false)
        {
            DirtyRegionSettings::ReportOnly
        } else {
            DirtyRegionSettings::Default
        },
        if shared.zones.is_none() {
            ColorFormat::Rgba8
        } else {
            ColorFormat::Bgra8
        },
        shared,
    );
    Receiver::start_free_threaded(settings).map_err(|error| anyhow::anyhow!("{error:?}"))
}

pub(crate) struct Receiver {
    frames: Option<Frames>,
    gpu_path: bool,
    sampler: Option<zone_gpu::Sampler>,
    gpu_failed: bool,
    crosshair: Option<Watch>,
    crosshair_failed: bool,
    clock: SourceClock,
    rhythm: rhythm::Rhythm,
    shared: Arc<Shared>,
    staging: Option<(D3D11_TEXTURE2D_DESC, ID3D11Texture2D)>,
    last_frame: Option<Instant>,
    previous: Arc<[u8]>,
    sequence: u64,
}

impl GraphicsCaptureApiHandler for Receiver {
    type Flags = Arc<Shared>;
    type Error = anyhow::Error;

    fn new(ctx: Context<Self::Flags>) -> Result<Self> {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
        Ok(Self {
            frames: None,
            gpu_path: std::env::var_os("FLYHIGHSCALING_CPU_CAPTURE").is_none(),
            sampler: None,
            gpu_failed: false,
            crosshair: None,
            crosshair_failed: false,
            clock: SourceClock::default(),
            rhythm: rhythm::Rhythm::default(),
            shared: ctx.flags,
            staging: None,
            last_frame: None,
            previous: Arc::from([]),
            sequence: 0,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame<'_>,
        control: InternalCaptureControl,
    ) -> Result<()> {
        if self.shared.stopped() {
            control.stop();
            return Ok(());
        }
        let now = Instant::now();
        self.shared.capture_arrival(now);
        let composed = composition_time(frame, now);
        if self.gpu_path
            && self.shared.zones.is_none()
            && !self.shared.plays_video()
            && self.rhythm.rests(composed)
        {
            return Ok(());
        }
        let delivered = self.deliver(frame, composed, now);
        self.observe_zones(frame, now);
        delivered
    }

    fn on_closed(&mut self) -> Result<()> {
        self.shared.stop();
        Ok(())
    }
}

impl Receiver {
    fn deliver(&mut self, frame: &Frame<'_>, composed: Instant, now: Instant) -> Result<()> {
        let fall_back = self
            .shared
            .zones
            .as_ref()
            .is_some_and(|o| o.enabled.load(std::sync::atomic::Ordering::Relaxed));
        let (width, height) = (frame.width(), frame.height());
        if self.gpu_path {
            let size = self.shared.render_size((width, height));
            if let Some(report) = self.shared.zones.as_ref().and_then(|zones| zones.report()) {
                self.clock.report(&report);
            }
            match self.accept_gpu(frame, (width, height), size, composed) {
                Ok(accepted) => {
                    self.shared.readback_completed(now);
                    let copied = Instant::now();
                    match &accepted {
                        Accepted::New(_) => self.rhythm.new_frame(composed),
                        Accepted::Repeat | Accepted::Aside | Accepted::Seen(_) => {
                            self.rhythm.repeat();
                        }
                        Accepted::Busy | Accepted::Waiting => {}
                    }
                    let what = match &accepted {
                        Accepted::New(_) => "new",
                        Accepted::Repeat => "same",
                        Accepted::Aside | Accepted::Seen(_) => "aside",
                        Accepted::Busy => "busy",
                        Accepted::Waiting => "waiting",
                    };
                    let new = match accepted {
                        Accepted::New(gpu) => {
                            self.sequence = self.shared.capture(
                                size.0,
                                size.1,
                                composed,
                                Pixels::Gpu(gpu.clone()),
                            );
                            Some(gpu)
                        }
                        Accepted::Repeat | Accepted::Aside => None,
                        Accepted::Seen(gpu) => {
                            self.shared.page_changed(size, composed, gpu);
                            None
                        }
                        Accepted::Busy => {
                            self.shared.capture_busy();
                            None
                        }
                        Accepted::Waiting => {
                            self.shared.frames_wanted();
                            None
                        }
                    };
                    self.note(what, composed, now, copied);
                    if let Some(gpu) = new {
                        self.find_crosshair(frame, &gpu, now);
                    }
                    if !(fall_back && self.gpu_failed) {
                        return Ok(());
                    }
                }
                Err(error) => {
                    self.shared
                        .log("warn", "capture.gpu_fallback", format!("{error:#}"));
                    self.gpu_path = false;
                    self.frames = None;
                    self.shared.stop_following_video();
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
            return Ok(());
        }
        self.previous = pixels.clone();
        let mut rgba = pixels.to_vec();
        if frame.desc().Format == DXGI_FORMAT_B8G8R8A8_UNORM {
            gpu_frames::swap_red_blue(&mut rgba);
        }
        self.shared
            .capture(width, height, composed, Pixels::Cpu(rgba.into()));
        Ok(())
    }

    fn observe_zones(&mut self, frame: &Frame<'_>, now: Instant) {
        if self.shared.zones.is_none() {
            self.sampler = None;
            self.gpu_failed = false;
        } else if !self.gpu_failed
            && let Err(e) = self.observe_gpu(frame, now)
        {
            self.shared
                .log("warn", "zones.gpu_fallback", format!("{e:#}"));
            self.gpu_failed = true;
            self.sampler = None;
        }
    }

    fn accept_gpu(
        &mut self,
        frame: &Frame<'_>,
        source_size: (u32, u32),
        size: (u32, u32),
        composed: Instant,
    ) -> Result<Accepted> {
        if self.frames.is_none() {
            self.frames = Some(Frames::new(frame.device())?);
        }
        let frames = self.frames.as_mut().unwrap();
        if self.shared.zones.is_none()
            && !self.shared.follows_video()
            && source_size == size
            && let Some(accepted) = frames.copy(
                frame.device_context(),
                frame.as_raw_texture(),
                size,
                &self.shared.frame_pool,
            )?
        {
            return Ok(accepted);
        }
        frames.accept(
            frame.device_context(),
            frame.as_raw_texture(),
            source_size,
            size,
            &self.shared.frame_pool,
            &mut |changed| {
                if self.shared.follows_video() {
                    self.shared
                        .video_capture(composed, changed, painted(frame, source_size))
                } else if self.clock.frame(host_ms(composed), changed) {
                    Counts::Frame
                } else {
                    Counts::Aside
                }
            },
        )
    }

    fn note(&self, what: &'static str, composed: Instant, now: Instant, copied: Instant) {
        if let Some(recorder) = self.shared.recorder() {
            let ms = |time: Duration| time.as_secs_f32() * 1000.;
            recorder.note_at(
                copied,
                crate::recording::Moment::Captured {
                    what,
                    behind_ms: ms(now.saturating_duration_since(composed)),
                    copy_ms: ms(copied.saturating_duration_since(now)),
                    sequence: self.sequence,
                },
            );
        }
    }

    fn find_crosshair(&mut self, frame: &Frame<'_>, picture: &GpuFrame, now: Instant) {
        if self.crosshair_failed || !self.shared.protects_crosshair() {
            self.crosshair = None;
            return;
        }
        let found = (|| {
            if !(self.crosshair.as_ref()).is_some_and(|watch| watch.fits(picture)) {
                self.crosshair = Some(Watch::new(picture)?);
            }
            let watch = self.crosshair.as_mut().unwrap();
            watch.frame(frame.device_context(), picture, now)
        })();
        match found {
            Ok(Some(shape)) => self.shared.crosshair_found(shape),
            Ok(None) => {}
            Err(error) => {
                self.shared
                    .log("warn", "crosshair.failed", format!("{error:#}"));
                self.crosshair_failed = true;
            }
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

pub(crate) fn qpc_frequency() -> Option<i64> {
    use windows::Win32::System::Performance::QueryPerformanceFrequency;
    // The frequency is fixed at boot.
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut frequency = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency
    });
    (frequency > 0).then_some(frequency)
}

fn composition_time(frame: &Frame<'_>, now: Instant) -> Instant {
    use windows::Win32::System::Performance::QueryPerformanceCounter;
    let Ok(composed) = frame.timestamp() else {
        return now;
    };
    let Some(frequency) = qpc_frequency() else {
        return now;
    };
    let mut counter = 0_i64;
    if unsafe { QueryPerformanceCounter(&mut counter) }.is_err() {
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
