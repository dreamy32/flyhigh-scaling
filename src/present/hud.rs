use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::{
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
                DXGI_ERROR_WAS_STILL_DRAWING,
            },
            Gdi::*,
        },
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::w,
};

use super::{Target, position_overlay};
use crate::{
    gpu_frames::GpuFrame,
    preferences::{Content, OutputRate, Quality},
    resources::{self, Sample},
    session::{HudMetrics, Picture, Pixels, Shared},
    zones::Report,
};

struct ZonePanel {
    report: Option<Report>,
    ring_drops: u64,
    worker_drops: u64,
    missing_pts: u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Way {
    pub mode: Option<i32>,
    pub tearing: bool,
    pub gdi: bool,
}

impl Way {
    fn name(self) -> &'static str {
        match self.mode {
            _ if self.gdi => "GDI, through DWM",
            Some(0) => "through DWM, composed",
            Some(1) => "past DWM, hardware plane",
            Some(2) => "past DWM, direct flip",
            _ => "—",
        }
    }

    fn sync(self) -> Option<&'static str> {
        matches!(self.mode, Some(1 | 2)).then_some(if self.tearing { "tearing" } else { "vsync" })
    }
}

struct Hud {
    stats: HudMetrics,
    own: Option<Sample>,
    hz: u32,
    zones: Option<ZonePanel>,
    scale: f32,
    shade: f32,
    backing: f32,
    full: bool,
    numbers: Option<[f32; 4]>,
    uncapped: bool,
    pacer: Option<serde_json::Value>,
    way: Way,
    overloaded: Option<f32>,
    covered_by: Option<String>,
}

#[derive(Default)]
pub(super) struct Readout {
    values: [Option<f32>; 4],
    targets: [Option<f32>; 4],
    measured: Option<Instant>,
    at: Option<Instant>,
    overloaded_since: Option<Instant>,
}

const OVERLOADED: f32 = 0.95;
const OVERLOADED_FOR: Duration = Duration::from_secs(2);

const FOLLOW: Duration = Duration::from_millis(100);
const MEASURE: Duration = Duration::from_millis(330);
const WOBBLE: f32 = 2.;

impl Readout {
    fn follow(&mut self, measured: [Option<f32>; 4], now: Instant) -> ([f32; 4], bool) {
        let due = self
            .measured
            .is_none_or(|last| now.duration_since(last) >= MEASURE);
        let appeared = measured
            .iter()
            .zip(&self.targets)
            .any(|(new, old)| new.is_some() != old.is_some());
        if due || appeared {
            self.targets = measured;
            self.measured = Some(now);
        }
        let targets = self.targets;
        let elapsed = self
            .at
            .map_or(STEP, |last| now.duration_since(last).min(STEP));
        self.at = Some(now);
        let closed = 1. - (-elapsed.as_secs_f32() / FOLLOW.as_secs_f32()).exp();
        let mut shown = [0.; 4];
        let mut running = false;
        for ((value, target), out) in self.values.iter_mut().zip(targets).zip(&mut shown) {
            *value = match (target, *value) {
                (None, _) => None,
                (Some(target), None) => Some(target),
                (Some(target), Some(was)) if (target - was).abs() < WOBBLE => Some(target),
                (Some(target), Some(was)) => {
                    let next = was + (target - was) * closed;
                    if (target - next).abs() < 0.5 {
                        Some(target)
                    } else {
                        running = true;
                        Some(next)
                    }
                }
            };
            *out = value.unwrap_or_default();
        }
        (shown, running)
    }
}

const WIDTH: i32 = 264;
const FULL_WIDTH: i32 = 300;
const LABEL: i32 = 42;
const ROWS: i32 = 11;
const GRAPH: i32 = 30;
const BAR: i32 = 2;
const BAR_STEP: i32 = 3;
const PAD: i32 = 4;
const TITLE: i32 = 24;
const LINE: i32 = 15;
const MARK: i32 = 17;
const TOP: i32 = PAD - (TITLE - MARK) / 2;
const WIDTH_STEP: i32 = 8;
const BACK: u32 = 0x000000;
const TEXT: u32 = 0xf2f2f2;
const MUTED: u32 = 0x9c9c9c;
const WARN: u32 = 0xff5a4f;
const DARK_INK: [u8; 3] = [0x10, 0x0c, 0x0b];
const DARK_WARN: [u8; 3] = [0x28, 0x28, 0xc6];
const DARK_ABOVE: f32 = 0.6;
const TURN: Duration = Duration::from_millis(350);
const STEP: Duration = Duration::from_millis(33);
const LIGHT_BELOW: f32 = 0.45;
const WING: u32 = 0x737373;
const WINGS: [([(f32, f32); 3], u32); 2] = [
    ([(91.36, 7.51), (6.00, 84.00), (48.01, 61.48)], 0xffffff),
    ([(92.64, 8.49), (51.99, 64.52), (70.00, 94.00)], WING),
];

fn lines(stats: &HudMetrics, zones: Option<&ZonePanel>, full: bool) -> i32 {
    let motion = i32::from(stats.motion.is_some());
    if !full {
        return motion;
    }
    ROWS + motion
        + i32::from(stats.recorded.is_some())
        + i32::from(stats.late + stats.busy > 0)
        + i32::from(stats.warp.is_some())
        + zones.map_or(0, |zones| 1 + zone_lines(zones))
}

fn width(full: bool) -> i32 {
    if full { FULL_WIDTH } else { WIDTH }
}

fn height(stats: &HudMetrics, zones: Option<&ZonePanel>, full: bool) -> i32 {
    if !full {
        let more = lines(stats, zones, full) * LINE;
        return PAD + MARK + PAD + if more > 0 { more + PAD } else { 0 };
    }
    TOP + TITLE + lines(stats, zones, full) * LINE + PAD + GRAPH + PAD
}

fn zone_lines(zones: &ZonePanel) -> i32 {
    let listed = zones
        .report
        .as_ref()
        .map_or(1, |report| report.zones.len().clamp(1, 2) as i32);
    listed + i32::from(zones.drops() > 0)
}

impl ZonePanel {
    fn drops(&self) -> u64 {
        self.ring_drops + self.worker_drops + self.missing_pts
    }
}

struct Layout {
    area: RECT,
    scale: f32,
    width_px: i32,
    width: i32,
    height: i32,
    right: bool,
    bounds_left: i32,
    bounds_top: i32,
}

fn layout(output: HWND, bounds: RECT, width: i32, height: i32) -> Layout {
    use crate::preferences::HudCorner;
    let style = super::hud_style();
    let dpi = unsafe { GetDpiForWindow(output) }.max(96) as f32 / 96.;
    let width_px = (bounds.right - bounds.left).max(1);
    let height_px = (bounds.bottom - bounds.top).max(1);
    let inset = (12. * dpi).round() as i32;
    let inset = inset.min(width_px / 8).min(height_px / 8);
    let scale = (dpi * style.scale())
        .min((width_px - 2 * inset) as f32 / width as f32)
        .min((height_px - 2 * inset) as f32 / height as f32);
    let (w, h) = (
        (width as f32 * scale).round().max(1.) as i32,
        (height as f32 * scale).round().max(1.) as i32,
    );
    let right = matches!(style.corner, HudCorner::TopRight | HudCorner::BottomRight);
    let bottom = matches!(style.corner, HudCorner::BottomLeft | HudCorner::BottomRight);
    let left = if right {
        bounds.right - inset - w
    } else {
        bounds.left + inset
    };
    let top = if bottom {
        bounds.bottom - inset - h
    } else {
        bounds.top + inset
    };
    Layout {
        area: RECT {
            left,
            right: left + w,
            top,
            bottom: top + h,
        },
        scale,
        width_px,
        width,
        height,
        right,
        bounds_left: bounds.left,
        bounds_top: bounds.top,
    }
}

fn fit(pixels: &[u8], (width, height): (usize, usize), scale: f32) -> usize {
    let mut used = 0;
    for row in pixels.chunks_exact(width * 4).take(height) {
        if let Some(last) = row
            .as_chunks::<4>()
            .0
            .iter()
            .rposition(|pixel| pixel[3] > 0)
        {
            used = used.max(last + 1);
        }
    }
    let unit = scale.max(0.01);
    if used as f32 <= ((PAD + MARK) as f32 * unit).round() {
        return height.clamp(1, width);
    }
    let units = (used as f32 / unit).ceil() as i32 + PAD;
    let snapped = (units + WIDTH_STEP - 1) / WIDTH_STEP * WIDTH_STEP;
    ((snapped as f32 * unit).round() as usize).clamp(1, width)
}

fn plate(pixels: &mut [u8], (width, height): (usize, usize), kept: usize, hud: &Hud) {
    const RADIUS: f32 = 6.;
    let dark = [0x10_u8, 0x0c, 0x0b];
    let light = [0xf2_u8, 0xf2, 0xf2];
    let ground: [f32; 3] = std::array::from_fn(|c| {
        f32::from(dark[c]) + (f32::from(light[c]) - f32::from(dark[c])) * hud.shade
    });
    let radius = RADIUS * hud.scale;
    let (w, h) = (kept as f32, height as f32);
    for (y, row) in pixels.chunks_exact_mut(width * 4).enumerate().take(height) {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate().take(kept) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = px.clamp(radius, (w - radius).max(radius));
            let cy = py.clamp(radius, (h - radius).max(radius));
            let past = ((px - cx).hypot(py - cy) - radius).max(0.);
            let cover = (1. - past).clamp(0., 1.) * hud.backing;
            if cover <= 0. {
                continue;
            }
            let under = cover * (1. - f32::from(pixel[3]) / 255.);
            for c in 0..3 {
                pixel[c] = (f32::from(pixel[c]) + ground[c] * under).round().min(255.) as u8;
            }
            pixel[3] = (f32::from(pixel[3]) + 255. * under).round().min(255.) as u8;
        }
    }
}

fn crop(pixels: &[u8], width: usize, kept: usize) -> Vec<u8> {
    pixels
        .chunks_exact(width * 4)
        .flat_map(|row| &row[..kept * 4])
        .copied()
        .collect()
}

fn toward_color(shading: &mut Shade, picture_dark: bool, now: Instant) -> f32 {
    use crate::preferences::HudColor;
    let dark = match super::hud_style().color {
        HudColor::Auto => picture_dark,
        HudColor::Light => false,
        HudColor::Dark => true,
    };
    shading.toward(dark, now)
}

fn delay_text(delay: f32, drawn: f64) -> String {
    if drawn > 0. && delay.is_finite() {
        format!("{delay:.0}")
    } else {
        "—".into()
    }
}

fn on_screen(drawn: f64, hz: u32) -> f64 {
    if hz == 0 {
        drawn
    } else {
        drawn.min(f64::from(hz))
    }
}

pub(super) fn follows_picture() -> bool {
    super::hud_style().color == crate::preferences::HudColor::Auto
}

#[allow(clippy::too_many_arguments)]
fn compose(
    shared: &Shared,
    output: HWND,
    bounds: RECT,
    hz: u32,
    full: bool,
    way: Way,
    uncapped: bool,
    readout: &mut Readout,
    now: Instant,
) -> (Hud, Layout, bool) {
    let zones = shared.zones.as_ref().map(|o| ZonePanel {
        report: o.report(),
        ring_drops: o.gpu_drops.load(Ordering::Relaxed),
        worker_drops: o.missed.load(Ordering::Relaxed),
        missing_pts: o.missing_pts.load(Ordering::Relaxed),
    });
    let mut stats = shared.hud_metrics();
    stats.motion = (super::hud_style().motion).then(|| shared.motion((!way.tearing).then_some(hz)));
    let layout = layout(
        output,
        bounds,
        width(full),
        height(&stats, zones.as_ref(), full),
    );
    let measured = |value: f64, live: f64| (live > 0.).then_some(value as f32);
    let (numbers, running) = readout.follow(
        [
            measured(stats.unique, stats.unique),
            measured(on_screen(stats.drawn, hz), stats.drawn),
            measured(stats.drawn, stats.drawn),
            measured(stats.age_ms + stats.display_ms, stats.drawn),
        ],
        now,
    );
    let own = resources::latest();
    let load = own.map_or(0., |sample| sample.gpu_all);
    if load >= OVERLOADED {
        readout.overloaded_since.get_or_insert(now);
    } else {
        readout.overloaded_since = None;
    }
    let overloaded = readout
        .overloaded_since
        .is_some_and(|since| now.duration_since(since) >= OVERLOADED_FOR)
        .then_some(load);
    let hud = Hud {
        stats,
        own,
        overloaded,
        covered_by: shared.cover.names(now),
        hz,
        zones,
        scale: layout.scale,
        shade: 0.,
        backing: super::hud_style().background.opacity(),
        full,
        numbers: Some(numbers),
        uncapped,
        pacer: full
            .then(|| shared.pacer_report())
            .flatten()
            .and_then(|report| serde_json::from_str(&report).ok()),
        way,
    };
    (hud, layout, running)
}

fn frame_image(
    mut hud: Hud,
    layout: &Layout,
    (frame_width, frame_height): (u32, u32),
) -> Result<super::overlay::Image> {
    let to_frame = frame_width as f32 / layout.width_px as f32;
    hud.scale = layout.scale * to_frame;
    let width = ((layout.width as f32 * hud.scale).round() as u32).clamp(1, frame_width);
    let height = ((layout.height as f32 * hud.scale).round() as u32).clamp(1, frame_height);
    let (pixels, kept) = layer(&hud, (width as i32, height as i32), |_, pixels, kept| {
        (crop(pixels, width as usize, kept), kept as u32)
    })?;
    let place = |offset: i32, room: u32, size: u32| {
        ((offset as f32 * to_frame).round().max(0.) as u32).min(room - size)
    };
    let offset_x = (layout.area.left - layout.bounds_left) as f32 * to_frame;
    let left = if layout.right {
        let right_edge = (offset_x + width as f32).round() as u32;
        right_edge.saturating_sub(kept).min(frame_width - kept)
    } else {
        place(layout.area.left - layout.bounds_left, frame_width, kept)
    };
    Ok(super::overlay::Image {
        left,
        top: place(layout.area.top - layout.bounds_top, frame_height, height),
        pixels,
        width: kept,
        height,
    })
}

fn sample_under(
    shared: &Shared,
    backdrop: &mut Backdrop,
    shown: Option<&Picture>,
    area: RECT,
    bounds: RECT,
) {
    if let Some(frame) = shown
        && let Some(region) = covered(area, bounds, (frame.width, frame.height))
    {
        match backdrop.sample(frame, region) {
            Ok(Some(luma)) => shared.log(
                "info",
                "hud.text",
                format!(
                    "{} over a picture at {:.0}% brightness",
                    if backdrop.dark { "dark" } else { "light" },
                    luma * 100.0
                ),
            ),
            Ok(None) => {}
            Err(error) => {
                shared.log("warn", "hud.backdrop_failed", format!("{error:#}"));
                *backdrop = Backdrop::off(backdrop.dark);
            }
        }
    }
}

pub(super) fn sample_backdrop(
    output: HWND,
    bounds: RECT,
    shared: &Shared,
    backdrop: &mut Backdrop,
    shown: Option<&Picture>,
    full: bool,
) {
    let mut stats = shared.hud_metrics();
    stats.motion = super::hud_style().motion.then_some(None);
    let height = height(&stats, None, full);
    let area = layout(output, bounds, width(full), height).area;
    sample_under(shared, backdrop, shown, area, bounds);
}

#[derive(Clone, Copy)]
pub(super) struct Scene {
    pub output: isize,
    pub bounds: RECT,
    pub frame: (u32, u32),
    pub hz: u32,
    pub full: bool,
    pub way: Way,
    pub uncapped: bool,
    pub dark: bool,
    pub aside: bool,
}

impl Scene {
    /// A window of its own follows these at once.
    fn place(&self) -> (isize, RECT, bool) {
        (self.output, self.bounds, self.aside)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Place {
    /// Drawn into the output's pictures.
    Frame,
    /// A window over the output.
    Window,
}

/// Paints on a thread of its own: the present thread has a millisecond left before the refresh, and misses it when it
/// paints.
pub(super) struct Painter {
    scene: Arc<Mutex<Option<Scene>>>,
    image: Arc<Mutex<Option<super::overlay::Image>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

const SMOOTH: Duration = Duration::from_millis(33);
const AT_REST: Duration = Duration::from_millis(330);
// Dropping the painter joins its thread on the present thread.
const STOP_CHECK: Duration = Duration::from_millis(10);

impl Painter {
    pub(super) fn start(shared: Arc<Shared>, place: Place) -> Self {
        let scene: Arc<Mutex<Option<Scene>>> = Arc::default();
        let image: Arc<Mutex<Option<super::overlay::Image>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (scene, image, stop) = (scene.clone(), image.clone(), stop.clone());
            thread::Builder::new()
                .name("hud".into())
                .spawn(move || {
                    let window = match (place == Place::Window).then(super::open_hud).transpose() {
                        Ok(window) => window,
                        Err(error) => {
                            shared.log("warn", "debug_overlay.failed", format!("{error:#}"));
                            return;
                        }
                    };
                    let mut readout = Readout::default();
                    let mut shading = Shade::default();
                    let mut failed = false;
                    let mut published = None;
                    while !stop.load(Ordering::Acquire) {
                        let started = Instant::now();
                        let current = *scene.lock().unwrap();
                        let mut every = AT_REST;
                        if let Some(scene) = current
                            && !failed
                        {
                            let (mut hud, layout, running) = compose(
                                &shared,
                                HWND(scene.output as _),
                                scene.bounds,
                                scene.hz,
                                scene.full,
                                scene.way,
                                scene.uncapped,
                                &mut readout,
                                started,
                            );
                            hud.shade = toward_color(&mut shading, scene.dark, started);
                            if scene.full || running || shading.moving() {
                                every = SMOOTH;
                            }
                            if scene.aside
                                && let Some([new, screen, drawn, delay]) = &mut hud.numbers
                            {
                                (*screen, *drawn, *delay) = (*new, *new, f32::NAN);
                                // the window itself is shown, and nobody counts its pictures
                                hud.stats.motion = hud.stats.motion.map(|_| None);
                            }
                            let painted = match &window {
                                Some(window) => {
                                    in_window(window.0, &hud, &layout, HWND(scene.output as _))
                                        .map(|()| None)
                                }
                                None => frame_image(hud, &layout, scene.frame).map(Some),
                            };
                            match painted {
                                Ok(None) => {}
                                Ok(painted) if published == painted => {}
                                Ok(Some(painted)) => {
                                    published = Some(painted.clone());
                                    *image.lock().unwrap() = Some(painted);
                                }
                                Err(error) => {
                                    shared.log(
                                        "warn",
                                        "debug_overlay.failed",
                                        format!("{error:#}"),
                                    );
                                    failed = true;
                                }
                            }
                        }
                        let until = started + every;
                        while !stop.load(Ordering::Acquire) {
                            let left = until.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                break;
                            }
                            if window.is_some() {
                                handle_messages();
                                let place = |scene: Option<Scene>| scene.map(|scene| scene.place());
                                if place(*scene.lock().unwrap()) != place(current) {
                                    break;
                                }
                            }
                            thread::sleep(left.min(STOP_CHECK));
                        }
                    }
                })
                .ok()
        };
        Self {
            scene,
            image,
            stop,
            thread,
        }
    }

    pub(super) fn show(&self, scene: Scene) {
        *self.scene.lock().unwrap() = Some(scene);
    }

    pub(super) fn take(&self) -> Option<super::overlay::Image> {
        self.image.lock().unwrap().take()
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn in_window(window: HWND, hud: &Hud, layout: &Layout, output: HWND) -> Result<()> {
    let mut area = layout.area;
    let full_size = (area.right - area.left, area.bottom - area.top);
    layer(hud, full_size, |dc, _, kept| unsafe {
        let kept = kept as i32;
        if layout.right {
            area.left = area.right - kept;
        } else {
            area.right = area.left + kept;
        }
        let size = SIZE {
            cx: kept,
            cy: full_size.1,
        };
        position_overlay(window, Target::Window(output.0 as isize), area, true)?;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            window,
            None,
            Some(&POINT {
                x: area.left,
                y: area.top,
            }),
            Some(&size),
            Some(dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )?;
        anyhow::Ok(())
    })??;
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

fn handle_messages() {
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

fn layer<T>(
    hud: &Hud,
    (width, height): (i32, i32),
    use_it: impl FnOnce(HDC, &[u8], usize) -> T,
) -> Result<T> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let previous = SelectObject(dc, bitmap.into());
        paint(dc, hud);
        let _ = GdiFlush();
        let pixels =
            std::slice::from_raw_parts_mut(bits.cast::<u8>(), (width * height * 4) as usize);
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let coverage = pixel[0].max(pixel[1]).max(pixel[2]);
            pixel[3] = coverage;
            if hud.shade > 0. {
                let low = pixel[0].min(pixel[1]).min(pixel[2]);
                let ink = if u32::from(coverage - low) * 4 > u32::from(coverage) {
                    DARK_WARN
                } else {
                    DARK_INK
                };
                for (channel, ink) in pixel[..3].iter_mut().zip(ink) {
                    let dark = f32::from(ink) * f32::from(coverage) / 255.;
                    *channel = (f32::from(*channel) + (dark - f32::from(*channel)) * hud.shade)
                        .round() as u8;
                }
            }
        }
        let kept = fit(pixels, (width as usize, height as usize), hud.scale);
        if hud.backing > 0. {
            plate(pixels, (width as usize, height as usize), kept, hud);
        }
        let result = use_it(dc, pixels, kept);
        SelectObject(dc, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        Ok(result)
    }
}

struct Canvas {
    dc: HDC,
    scale: f32,
    title: HFONT,
    regular: HFONT,
}

fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

type Span = (String, u32);

fn muted(text: &str) -> Span {
    (text.to_owned(), MUTED)
}

fn value(text: String) -> Span {
    (text, TEXT)
}

fn pair(label: &str, text: String) -> [Span; 2] {
    [muted(&format!("{label} ")), value(text)]
}

const GAP: &str = "     ";
const SPACE: &str = "   ";

impl Canvas {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    fn fill(&self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        let rect = RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        };
        unsafe {
            SetDCBrushColor(self.dc, color(rgb));
            FillRect(self.dc, &rect, HBRUSH(GetStockObject(DC_BRUSH).0));
        }
    }

    fn suffix(&self, left: i32, (y, height): (i32, i32), (text, rgb): &Span) -> i32 {
        let (top, bottom) = (self.px(y), self.px(y + height));
        unsafe {
            let mut title = TEXTMETRICW::default();
            let mut small = TEXTMETRICW::default();
            SelectObject(self.dc, self.title.into());
            let _ = GetTextMetricsW(self.dc, &mut title);
            SelectObject(self.dc, self.regular.into());
            let _ = GetTextMetricsW(self.dc, &mut small);
            let baseline = top + (bottom - top - title.tmHeight) / 2 + title.tmAscent;
            let mut units: Vec<u16> = text.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(self.dc, &units, &mut size);
            let mut rect = RECT {
                left,
                top: baseline - small.tmAscent,
                right: left + size.cx + 1,
                bottom: baseline - small.tmAscent + small.tmHeight,
            };
            SetTextColor(self.dc, color(*rgb));
            DrawTextW(
                self.dc,
                &mut units,
                &mut rect,
                DT_SINGLELINE | DT_NOPREFIX | DT_LEFT | DT_TOP,
            );
            left + size.cx
        }
    }

    fn spans(&self, x: i32, (y, height): (i32, i32), spans: &[Span], font: HFONT) -> i32 {
        let (top, bottom) = (self.px(y), self.px(y + height));
        let mut left = self.px(x);
        unsafe {
            SelectObject(self.dc, font.into());
            for (text, rgb) in spans {
                if text.is_empty() {
                    continue;
                }
                let mut units: Vec<u16> = text.encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(self.dc, &units, &mut size);
                let mut rect = RECT {
                    left,
                    top,
                    right: left + size.cx + 1,
                    bottom,
                };
                SetTextColor(self.dc, color(*rgb));
                DrawTextW(
                    self.dc,
                    &mut units,
                    &mut rect,
                    DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_LEFT,
                );
                left += size.cx;
            }
        }
        left
    }

    fn mark(&self, x: i32, y: i32, size: i32) {
        const SUPER: i32 = 4;
        let (left, top, side) = (self.px(x), self.px(y), self.px(size).max(1));
        let big = side * SUPER;
        unsafe {
            let dc = CreateCompatibleDC(Some(self.dc));
            let bitmap = CreateCompatibleBitmap(self.dc, big, big);
            if dc.is_invalid() || bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return;
            }
            let previous = SelectObject(dc, bitmap.into());
            SetDCBrushColor(dc, color(BACK));
            let whole = RECT {
                left: 0,
                top: 0,
                right: big,
                bottom: big,
            };
            FillRect(dc, &whole, HBRUSH(GetStockObject(DC_BRUSH).0));
            SelectObject(dc, GetStockObject(NULL_PEN));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            let unit = big as f32 / 88.0;
            for (corners, rgb) in WINGS {
                let points = corners.map(|(cx, cy)| POINT {
                    x: ((cx - 5.5) * unit).round() as i32,
                    y: ((cy - 7.0) * unit).round() as i32,
                });
                SetDCBrushColor(dc, color(rgb));
                let _ = Polygon(dc, &points);
            }
            SetStretchBltMode(self.dc, HALFTONE);
            let _ = SetBrushOrgEx(self.dc, 0, 0, None);
            let _ = StretchBlt(
                self.dc,
                left,
                top,
                side,
                side,
                Some(dc),
                0,
                0,
                big,
                big,
                SRCCOPY,
            );
            SelectObject(dc, previous);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
    }

    fn render(&self, hud: &Hud) {
        let m = &hud.stats;
        let live = |text: String, recent: f64| if recent > 0. { text } else { "—".into() };
        let total = height(m, hud.zones.as_ref(), hud.full);
        self.fill(0, 0, width(hud.full), total, BACK);

        self.mark(PAD, TOP + (TITLE - MARK) / 2, MARK);
        let [unique, screen_fps, drawn, latency] = hud.numbers.unwrap_or([
            m.unique as f32,
            on_screen(m.drawn, hud.hz) as f32,
            m.drawn as f32,
            (m.age_ms + m.display_ms) as f32,
        ]);
        let idle = m.unique <= 0. && m.drawn <= 0.;
        if idle && !hud.full {
            return;
        }
        let mut title = vec![
            value(live(format!("{:.0}", unique), m.unique)),
            muted(" / "),
        ];
        if hud.uncapped {
            title.extend([
                value(live(format!("{:.0}", screen_fps), m.drawn)),
                muted(" of "),
            ]);
        }
        title.extend([
            value(live(format!("{:.0}", drawn), m.drawn)),
            muted(" / "),
            value(delay_text(latency, m.drawn)),
        ]);
        let end = self.spans(PAD + MARK + 7, (TOP, TITLE), &title, self.title);
        if !idle {
            let end = self.suffix(end, (TOP, TITLE), &muted(" ms"));
            if let Some(load) = hud.overloaded {
                self.suffix(
                    end,
                    (TOP, TITLE),
                    &(format!("   GPU {:.0}%", load * 100.), WARN),
                );
            } else if hud.covered_by.is_some() {
                self.suffix(end, (TOP, TITLE), &("   covered".into(), WARN));
            }
        }
        let mut y = TOP + TITLE;
        if let Some(motion) = m.motion {
            let (fps, longest) = motion.filter(|_| !idle).map_or_else(
                || ("—".into(), "—".into()),
                |motion| {
                    (
                        format!("{:.0}", motion.fps),
                        format!("{:.0}", motion.longest_ms),
                    )
                },
            );
            let spans = [
                muted("motion like "),
                value(fps),
                muted(" fps, longest pause "),
                value(longest),
                muted(" ms"),
            ];
            self.spans(PAD, (y, LINE), &spans, self.regular);
            y += LINE;
        }
        if !hud.full {
            return;
        }

        let mut row = |label: &str, spans: Vec<Span>| {
            self.spans(PAD, (y, LINE), &[muted(label)], self.regular);
            self.spans(PAD + LABEL, (y, LINE), &spans, self.regular);
            y += LINE;
        };
        let pacer = hud.pacer.as_ref();
        let report = |key: &str| pacer.and_then(|report| report[key].as_f64());
        let count = |key: &str| pacer.and_then(|report| report["counters"][key].as_u64());
        let tenths = |v: Option<f64>| v.map_or_else(|| "—".into(), |v| format!("{v:.1}"));
        let whole = |v: Option<f64>| v.map_or_else(|| "—".into(), |v| format!("{v:.0}"));
        let counted = |v: Option<u64>| v.map_or_else(|| "—".into(), |v| v.to_string());
        let rate = |fps: f64| live(format!("{fps:.0}"), fps);

        let g = &m.generation;
        let asked = match g.rate {
            OutputRate::Auto => format!(" up to x{}", g.max_factor),
            OutputRate::Multiplier => format!(" of x{}", g.factor),
            OutputRate::Display => " to refresh".into(),
            OutputRate::Fps => format!(" for {} fps", g.fps),
            OutputRate::Warp => String::new(),
        };
        let mut spans = match m.status.strip_prefix("Interpolation ") {
            Some(now) => vec![
                value(
                    pacer
                        .and_then(|report| report["factor"].as_u64())
                        .map_or_else(|| now.to_owned(), |factor| format!("x{factor}")),
                ),
                muted(&asked),
            ],
            None if m.status.contains("error") => vec![(m.status.to_owned(), WARN)],
            None => vec![muted(m.status)],
        };
        spans.extend([
            muted(SPACE),
            value(
                match g.quality {
                    Quality::Fast => "Fast",
                    Quality::Normal => "Normal",
                    Quality::Maximum => "Maximum",
                }
                .into(),
            ),
            muted(SPACE),
            value(
                match m.content {
                    Content::Auto | Content::Game => "Game",
                    Content::Video => "Video",
                    Content::Anime => "Anime",
                }
                .into(),
            ),
        ]);
        row("mode", spans);

        let mut spans = pair("in", rate(m.input)).to_vec();
        for (label, fps) in [("new", m.unique), ("gen", m.generated), ("out", m.drawn)] {
            spans.push(muted(SPACE));
            spans.extend(pair(label, rate(fps)));
        }
        if hud.uncapped {
            spans.push(muted(SPACE));
            spans.extend(pair("screen", rate(on_screen(m.drawn, hud.hz))));
        }
        row("fps", spans);

        let size =
            |size: Option<(u32, u32)>| size.map_or_else(|| "—".into(), |(w, h)| format!("{w}×{h}"));
        let hz = pacer
            .and_then(|report| report["display"]["display_hz"].as_f64())
            .unwrap_or(f64::from(hud.hz));
        row(
            "size",
            vec![
                value(size(m.extent)),
                muted("  net "),
                value(size(m.network)),
                muted(SPACE),
                muted(m.model.trim_start_matches("FlyHigh")),
                muted(SPACE),
                value(format!("{hz:.0} Hz")),
            ],
        );

        let mut spans = pair("pair", tenths(report("pair_cost_ms"))).to_vec();
        spans.push(muted(SPACE));
        spans.extend(pair("mid", tenths(report("mid_cost_ms"))));
        spans.push(muted(SPACE));
        spans.extend(pair("show", tenths(report("present_cost_ms"))));
        spans.push(muted(SPACE));
        spans.extend(pair("copy", live(format!("{:.1}", m.copy_ms), m.input)));
        spans.push(muted(" ms"));
        row("cost", spans);

        let mut spans = pair("pacer", whole(report("delay_ms"))).to_vec();
        spans.push(muted(SPACE));
        spans.extend(pair("present", live(format!("{:.0}", m.age_ms), m.drawn)));
        spans.push(muted(SPACE));
        spans.extend(pair(
            "screen",
            live(format!("{:.0}", m.display_ms), m.drawn),
        ));
        spans.push(muted(" ms"));
        row("delay", spans);

        let mut spans = pair("avg", tenths(report("late_avg_ms"))).to_vec();
        spans.push(muted(SPACE));
        spans.extend(pair("tail", tenths(report("late_tail_ms"))));
        spans.push(muted(" ms"));
        spans.push(muted(SPACE));
        spans.extend(pair("waits", counted(count("late_waits"))));
        spans.push(muted(SPACE));
        spans.extend(pair("fallbacks", counted(count("late_fallbacks"))));
        row("late", spans);

        let mut spans = match m.gaps_ms {
            Some((p95, max)) => {
                let mut spans = pair("p95", format!("{p95:.1}")).to_vec();
                spans.push(muted(SPACE));
                spans.extend(pair("max", format!("{max:.1}")));
                spans
            }
            None => pair("p95", "—".into()).to_vec(),
        };
        spans.push(muted(" ms"));
        spans.push(muted(SPACE));
        spans.extend(pair("source", tenths(report("source_hz"))));
        spans.push(muted(" Hz"));
        row("pace", spans);

        let drops = count("drops").unwrap_or_default();
        let mut spans = pair(
            "held",
            pacer
                .and_then(|report| report["queued"].as_u64())
                .map_or_else(|| "—".into(), |queued| queued.to_string()),
        )
        .to_vec();
        spans.push(muted(SPACE));
        spans.extend(pair("superseded", counted(count("superseded"))));
        spans.push(muted(SPACE));
        spans.push(muted("drops "));
        spans.push((drops.to_string(), if drops > 0 { WARN } else { TEXT }));
        row("queue", spans);

        let mut spans = vec![value(hud.way.name().into())];
        if let Some(sync) = hud.way.sync() {
            spans.extend([muted(SPACE), muted(sync)]);
        }
        if let Some(name) = &hud.covered_by {
            spans = vec![(format!("through DWM, under {name}"), WARN)];
        }
        row("path", spans);

        let own = |text: fn(Sample) -> String| hud.own.map_or_else(|| "—".into(), text);
        let mut spans = pair("ours", own(|s| format!("{:.0}%", s.gpu * 100.0))).to_vec();
        spans.push(muted(SPACE));
        spans.push(muted("all "));
        spans.push(match hud.own {
            Some(s) if s.gpu_all >= 0.95 => (format!("{:.0}%", s.gpu_all * 100.0), WARN),
            Some(s) => value(format!("{:.0}%", s.gpu_all * 100.0)),
            None => value("—".into()),
        });
        row("gpu", spans);

        let gigabytes = |bytes: u64| format!("{:.2}", bytes as f64 / 1_073_741_824.0);
        let mut spans = pair(
            "ours",
            own(|s| format!("{:.2}", s.vram as f64 / 1_073_741_824.0)),
        )
        .to_vec();
        spans.push(muted(SPACE));
        spans.extend(pair(
            "all",
            hud.own
                .map_or_else(|| "—".into(), |s| gigabytes(s.vram_all)),
        ));
        spans.push(muted(" GB"));
        row("vram", spans);

        if let Some(time) = m.recorded {
            let seconds = time.as_secs();
            row(
                "rec",
                vec![
                    value("diagnostics recording on".into()),
                    muted(SPACE),
                    value(format!("{}:{:02}", seconds / 60, seconds % 60)),
                ],
            );
        }

        let mut line = |spans: Vec<Span>| {
            self.spans(PAD, (y, LINE), &spans, self.regular);
            y += LINE;
        };
        if m.late + m.busy > 0 {
            line(vec![(format!("late {}   busy {}", m.late, m.busy), WARN)]);
        }

        if let Some(warp) = &m.warp {
            let spans = match warp.calibration {
                None => pair("warp", "no mouse".into()).to_vec(),
                Some(c) if warp.warped > 0.0 => {
                    let mut spans = pair("warp", format!("{:.0}", warp.warped)).to_vec();
                    spans.push(muted(GAP));
                    spans.extend(pair("camera", format!("{:.0}", warp.camera_ms)));
                    spans.push(muted(GAP));
                    spans.extend(pair("lag", format!("{:.0} ms", c.lag_ms)));
                    spans
                }
                Some(c) if !c.captured => pair("warp", format!("released  r {:.2}", c.r)).to_vec(),
                Some(c) if c.on => pair("warp", format!("on  lag {:.0} ms", c.lag_ms)).to_vec(),
                Some(c) => pair("warp", format!("learning  r {:.2}", c.r)).to_vec(),
            };
            let mut spans = spans;
            if warp.missed > 0 {
                spans.extend([muted(GAP), (format!("busy {}", warp.missed), WARN)]);
            }
            line(spans);
        }

        if let Some(zones) = &hud.zones {
            match &zones.report {
                None => {
                    line(pair("zones", "sampling…".into()).to_vec());
                    line(Vec::new());
                }
                Some(report) => {
                    let mut spans = pair("zones", format!("{:.0}/s", report.sampled_hz)).to_vec();
                    spans.extend([muted(GAP), muted(if report.gpu { "GPU" } else { "CPU" })]);
                    line(spans);
                    if report.zones.is_empty() {
                        line(vec![muted("none")]);
                    }
                    let more = report.zones.len().saturating_sub(2);
                    for (i, zone) in report.zones.iter().take(2).enumerate() {
                        let mut spans = pair(
                            &format!("zone {}", i + 1),
                            format!("{:.1}/s", zone.changes_hz),
                        )
                        .to_vec();
                        match (i, more) {
                            (1, 1..) => spans.extend([muted(GAP), muted(&format!("+{more} more"))]),
                            _ if zone.changes_hz >= 0.95 * report.sampled_hz => {
                                spans.extend([muted(GAP), muted("near cap")])
                            }
                            _ => {}
                        }
                        line(spans);
                    }
                }
            }
            if zones.drops() > 0 {
                line(vec![(
                    format!(
                        "drops {}   gpu {}   obs {}   pts {}",
                        zones.drops(),
                        zones.ring_drops,
                        zones.worker_drops,
                        zones.missing_pts
                    ),
                    WARN,
                )]);
            }
        }
        self.graph(
            &m.intervals,
            TOP + TITLE + lines(m, hud.zones.as_ref(), true) * LINE + PAD,
            hud,
        );
    }

    fn graph(&self, intervals: &[f32], top: i32, hud: &Hud) {
        let room = width(true) - 2 * PAD;
        let shown = &intervals[intervals.len().saturating_sub((room / BAR_STEP) as usize)..];
        if shown.is_empty() {
            return;
        }
        let usual = (shown.iter().sum::<f32>() / shown.len() as f32).max(0.1);
        let refresh = 1000. / hud.hz.max(1) as f32;
        let stutter = (usual * 2.).max(usual + refresh * 1.5);
        let scale = (usual * 3.).max(refresh * 1.5);
        let bottom = top + GRAPH;
        let height = |ms: f32| {
            ((ms / scale) * GRAPH as f32)
                .round()
                .clamp(1., GRAPH as f32) as i32
        };
        let left = PAD + room - shown.len() as i32 * BAR_STEP;
        for (index, &ms) in shown.iter().enumerate() {
            let bar = height(ms);
            let spike = ms > stutter;
            self.fill(
                left + index as i32 * BAR_STEP,
                bottom - bar,
                BAR,
                bar,
                if spike { WARN } else { MUTED },
            );
        }
        self.fill(PAD, bottom - height(usual), room, 1, TEXT);
    }
}

fn paint(dc: HDC, hud: &Hud) {
    unsafe {
        let font = |size: f32, weight| {
            CreateFontW(
                -(size * hud.scale).round().max(1.) as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            )
        };
        let title = font(16., 600);
        let regular = font(11.5, 400);
        let old_font = SelectObject(dc, regular.into());
        SetBkMode(dc, TRANSPARENT);
        Canvas {
            dc,
            scale: hud.scale,
            title,
            regular,
        }
        .render(hud);
        SelectObject(dc, old_font);
        let _ = DeleteObject(title.into());
        let _ = DeleteObject(regular.into());
    }
}

type Region = (u32, u32, u32, u32);

fn covered(area: RECT, bounds: RECT, (width, height): (u32, u32)) -> Option<Region> {
    let (bounds_w, bounds_h) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    if bounds_w <= 0 || bounds_h <= 0 {
        return None;
    }
    let map = |at: i32, from: i32, span: i32, size: u32| {
        (i64::from(at - from) * i64::from(size) / i64::from(span)).clamp(0, i64::from(size)) as u32
    };
    let region = (
        map(area.left, bounds.left, bounds_w, width),
        map(area.top, bounds.top, bounds_h, height),
        map(area.right, bounds.left, bounds_w, width),
        map(area.bottom, bounds.top, bounds_h, height),
    );
    (region.0 < region.2 && region.1 < region.3).then_some(region)
}

fn mean_luma(pixels: &[u8], pitch: usize, (width, rows): (usize, usize)) -> f32 {
    let (step_x, step_y) = (width.div_ceil(64).max(1), rows.div_ceil(64).max(1));
    let (mut sum, mut count) = (0_u64, 0_u64);
    for y in (0..rows).step_by(step_y) {
        for x in (0..width).step_by(step_x) {
            let at = y * pitch + x * 4;
            let Some(p) = pixels.get(at..at + 3) else {
                continue;
            };
            sum += u64::from(p[0]) * 213 + u64::from(p[1]) * 715 + u64::from(p[2]) * 72;
            count += 1;
        }
    }
    if count == 0 {
        return 0.0;
    }
    sum as f32 / (count as f32 * 255_000.0)
}

#[derive(Default)]
pub(super) struct Backdrop {
    staging: Option<(ID3D11Device, ID3D11Texture2D, (u32, u32))>,
    pending: bool,
    failed: bool,
    pub(super) dark: bool,
}

#[derive(Default)]
struct Shade {
    value: f32,
    at: Option<Instant>,
}

impl Shade {
    fn toward(&mut self, dark: bool, now: Instant) -> f32 {
        let target = if dark { 1. } else { 0. };
        let step = self.at.map_or(1., |last| {
            now.duration_since(last).min(STEP).as_secs_f32() / TURN.as_secs_f32()
        });
        self.value += (target - self.value).clamp(-step, step);
        self.at = Some(now);
        self.value * self.value * (3. - 2. * self.value)
    }

    fn moving(&self) -> bool {
        self.value > 0. && self.value < 1.
    }

    #[cfg(test)]
    fn turning(&self, dark: bool) -> bool {
        self.value != if dark { 1. } else { 0. }
    }
}

impl Backdrop {
    fn off(dark: bool) -> Self {
        Self {
            failed: true,
            dark,
            ..Self::default()
        }
    }

    fn sample(&mut self, frame: &Picture, region: Region) -> Result<Option<f32>> {
        if self.failed {
            return Ok(None);
        }
        let mut changed = None;
        if self.pending {
            match self.read()? {
                Some(luma) => changed = self.settle(luma),
                None => return Ok(None),
            }
        }
        match &frame.pixels {
            Pixels::Cpu(bytes) => {
                let pitch = frame.width as usize * 4;
                let (left, top, right, bottom) = region;
                let start = top as usize * pitch + left as usize * 4;
                let luma = mean_luma(
                    bytes.get(start..).unwrap_or_default(),
                    pitch,
                    ((right - left) as usize, (bottom - top) as usize),
                );
                Ok(self.settle(luma).or(changed))
            }
            Pixels::Gpu(gpu) => {
                self.copy(gpu, region)?;
                Ok(changed)
            }
        }
    }

    fn settle(&mut self, luma: f32) -> Option<f32> {
        let dark = if luma > DARK_ABOVE {
            true
        } else if luma < LIGHT_BELOW {
            false
        } else {
            self.dark
        };
        let changed = dark != self.dark;
        self.dark = dark;
        changed.then_some(luma)
    }

    fn copy(&mut self, frame: &GpuFrame, (left, top, right, bottom): Region) -> Result<()> {
        let size = (right - left, bottom - top);
        let device = frame.device();
        if !self
            .staging
            .as_ref()
            .is_some_and(|(made_on, _, made)| made_on == device && *made == size)
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut texture = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
            self.staging = Some((device.clone(), texture.context("No staging texture")?, size));
        }
        let (device, staging, _) = self.staging.as_ref().unwrap();
        let region = D3D11_BOX {
            left,
            top,
            front: 0,
            right,
            bottom,
            back: 1,
        };
        unsafe {
            device.GetImmediateContext()?.CopySubresourceRegion(
                staging,
                0,
                0,
                0,
                0,
                frame.texture(),
                0,
                Some(&region),
            );
        }
        self.pending = true;
        Ok(())
    }

    fn read(&mut self) -> Result<Option<f32>> {
        let Some((device, staging, (width, height))) = self.staging.as_ref() else {
            return Ok(None);
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            let context = device.GetImmediateContext()?;
            match context.Map(
                staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                other => other?,
            }
            let pitch = mapped.RowPitch as usize;
            if mapped.pData.is_null() || pitch < *width as usize * 4 {
                context.Unmap(staging, 0);
                bail!("Invalid backdrop readback");
            }
            let pixels =
                std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * *height as usize);
            let luma = mean_luma(pixels, pitch, (*width as usize, *height as usize));
            context.Unmap(staging, 0);
            self.pending = false;
            Ok(Some(luma))
        }
    }
}

pub(super) unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests;
