use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, COLORONCOLOR, DIB_RGB_COLORS,
            EndPaint, HALFTONE, InvalidateRect, PAINTSTRUCT, SRCCOPY, SetBrushOrgEx,
            SetStretchBltMode, StretchDIBits, UpdateWindow,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentThread,
                SetThreadPriority, SetWaitableTimer, THREAD_PRIORITY_HIGHEST, TIMER_ALL_ACCESS,
                WaitForMultipleObjects, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Owned, w},
};

use crate::{
    capture::Target,
    session::{Picture, Shared},
    video_area::{Part, View},
    zones::{COLS, ROWS},
};

mod aside;
pub(crate) mod borders;
pub(crate) mod cover;
mod cursor;
mod flip;
mod hud;
mod layer;
mod overlay;

static COUNTER: AtomicBool = AtomicBool::new(true);

pub(crate) fn set_counter(on: bool) {
    COUNTER.store(on, Ordering::Relaxed);
}

static HUD_STYLE: std::sync::Mutex<crate::preferences::HudStyle> =
    std::sync::Mutex::new(crate::preferences::HudStyle {
        corner: crate::preferences::HudCorner::TopLeft,
        size: 100,
        color: crate::preferences::HudColor::Auto,
        background: crate::preferences::HudBackground::Off,
    });

pub(crate) fn set_hud(style: crate::preferences::HudStyle) {
    *HUD_STYLE.lock().unwrap() = style;
}

fn hud_style() -> crate::preferences::HudStyle {
    *HUD_STYLE.lock().unwrap()
}

static UNCAPPED: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_uncapped(on: bool) {
    UNCAPPED.store(on, Ordering::Relaxed);
}

pub(crate) fn uncapped() -> bool {
    UNCAPPED.load(Ordering::Relaxed)
}

use flip::{Borders, Flip, Shows, VBlank};

thread_local! {
    static PAINT: RefCell<Option<(u32, u32, Vec<u8>)>> = const { RefCell::new(None) };
    static DRAWN: Cell<bool> = const { Cell::new(false) };
}

struct OutputWindow(HWND);
impl Drop for OutputWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

enum Presenter {
    Flip(Flip),
    Gdi,
}

impl Presenter {
    fn name(&self) -> &'static str {
        match self {
            Self::Flip(flip) if flip.tearing() => "DXGI flip, tearing allowed",
            Self::Flip(_) => "DXGI flip",
            Self::Gdi => "GDI",
        }
    }

    fn set_overlay(&mut self, image: Option<overlay::Image>) {
        if let Self::Flip(flip) = self {
            flip.set_overlay(image);
        }
    }

    fn draw(&mut self, window: HWND, frame: &Picture, shows: Shows<'_>) -> Result<bool> {
        match self {
            Self::Flip(flip) => flip.draw(window, frame, shows).map(|()| true),
            Self::Gdi => {
                let mut bgra = frame.pixels.bytes()?.to_vec();
                crate::gpu_frames::swap_red_blue(&mut bgra);
                PAINT.with_borrow_mut(|current| *current = Some((frame.width, frame.height, bgra)));
                DRAWN.set(false);
                unsafe {
                    let _ = InvalidateRect(Some(window), None, false);
                    let _ = UpdateWindow(window);
                }
                Ok(DRAWN.get())
            }
        }
    }
}

fn open_output(
    target: Target,
    bounds: RECT,
    preview: bool,
    tearing: bool,
    layered: bool,
) -> Result<(OutputWindow, Presenter)> {
    if std::env::var_os("FLYHIGHSCALING_GDI").is_none() {
        match open_window(target, bounds, preview, true)
            .and_then(|window| Flip::new(tearing, layered).map(|flip| (window, flip)))
        {
            Ok((window, flip)) => {
                return Ok((window, Presenter::Flip(flip)));
            }
            Err(error) => crate::diagnostics::event(
                "warn",
                "present.flip_unavailable",
                None,
                format!("{error:#}"),
            ),
        }
    }
    Ok((open_window(target, bounds, preview, false)?, Presenter::Gdi))
}

fn pacer_summary(report: &str) -> Option<String> {
    let report: serde_json::Value = serde_json::from_str(report).ok()?;
    let ms = |key: &str| report[key].as_f64().unwrap_or(f64::NAN);
    let counter = |key: &str| report["counters"][key].as_u64().unwrap_or_default();
    Some(format!(
        "delay {:.1} ms · source {:.1} ms · pair {:.1} · mid {:.1} · present {:.1} · late avg {:.1} \
         tail {:.1} · factor {} · queued {} | drops {} · superseded {} · late fallbacks {} · \
         late waits {} · stale {} · holds {}",
        ms("delay_ms"),
        ms("source_interval_ms"),
        ms("pair_cost_ms"),
        ms("mid_cost_ms"),
        ms("present_cost_ms"),
        ms("late_avg_ms"),
        ms("late_tail_ms"),
        report["factor"],
        report["queued"],
        counter("drops"),
        counter("superseded"),
        counter("late_fallbacks"),
        counter("late_waits"),
        counter("stale"),
        counter("holds"),
    ))
}

#[cfg(test)]
pub(crate) fn tests_pacer_summary(report: &str) -> Option<String> {
    pacer_summary(report)
}

struct Above {
    window: isize,
    process: u32,
    path: Option<String>,
    class: String,
    size: (i32, i32),
}

impl Above {
    fn line(&self) -> String {
        let exe = self
            .path
            .as_deref()
            .and_then(|path| path.rsplit('\\').next())
            .map_or_else(|| format!("pid {}", self.process), str::to_owned);
        format!("{exe} · {} · {}×{}", self.class, self.size.0, self.size.1)
    }
}

fn covering(window: HWND, area: RECT) -> Vec<cover::Program> {
    let mut programs: Vec<cover::Program> = Vec::new();
    for above in windows_above(window, area) {
        if above.process == std::process::id() {
            continue;
        }
        if let Some(known) = programs
            .iter_mut()
            .find(|program| program.process == above.process)
        {
            known.windows.push(above.window);
            continue;
        }
        let name = above.path.as_deref().map_or_else(
            || "an unknown program".into(),
            |path| cover::named(path, crate::ui::display_name(path)),
        );
        programs.push(cover::Program {
            name,
            path: above.path,
            process: above.process,
            windows: vec![above.window],
        });
    }
    programs
}

fn windows_above(window: HWND, area: RECT) -> Vec<Above> {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut found = Vec::new();
    let mut above = unsafe { GetWindow(window, GW_HWNDPREV) };
    while let Ok(next) = above
        && !next.is_invalid()
        && found.len() < 16
    {
        unsafe {
            let mut rect = RECT::default();
            let mut cloaked = 0_u32;
            let _ = DwmGetWindowAttribute(
                next,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            if IsWindowVisible(next).as_bool()
                && cloaked == 0
                && GetWindowRect(next, &mut rect).is_ok()
                && rect.left < area.right
                && rect.right > area.left
                && rect.top < area.bottom
                && rect.bottom > area.top
            {
                let mut class = [0_u16; 128];
                let length = GetClassNameW(next, &mut class).max(0) as usize;
                let mut process = 0;
                GetWindowThreadProcessId(next, Some(&mut process));
                found.push(Above {
                    window: next.0 as isize,
                    process,
                    path: crate::capture::application_path(process),
                    class: String::from_utf16_lossy(&class[..length]),
                    size: (rect.right - rect.left, rect.bottom - rect.top),
                });
            }
            above = GetWindow(next, GW_HWNDPREV);
        }
    }
    found
}

/// The longest the output stands still when it comes back.
const CATCHES_UP: Duration = Duration::from_millis(250);
const PRESENT_LEAD: Duration = Duration::from_millis(1);
const LEAST_GAP: f64 = 0.8;
const ROOM_FOR: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Steady {
    held: Option<u32>,
    next: Option<(Option<u32>, Instant)>,
}

impl Steady {
    fn follow(&mut self, wanted: Option<u32>, now: Instant) -> Option<u32> {
        if wanted == self.held {
            self.next = None;
            return self.held;
        }
        match self.next {
            Some((next, since)) if next == wanted => {
                if now.saturating_duration_since(since) >= ROOM_FOR {
                    self.held = wanted;
                    self.next = None;
                }
            }
            _ => self.next = Some((wanted, now)),
        }
        self.held
    }
}
// WM_DISPLAYCHANGE is documented for a change of resolution, not of refresh rate alone.
const REFRESH_READ: Duration = Duration::from_secs(1);
// Frame statistics can name another presentation mode for a single present.
const MODE_CHANGE: u32 = 3;

#[derive(Default)]
struct PastComposition {
    past: bool,
    against: u32,
}

impl PastComposition {
    fn sample(&mut self, mode: Option<i32>) -> bool {
        if matches!(mode, Some(1 | 2)) == self.past {
            self.against = 0;
        } else {
            self.against += 1;
            if self.against >= MODE_CHANGE {
                self.past = !self.past;
                self.against = 0;
            }
        }
        self.past
    }
}

type Refresh = (u32, Option<Duration>);

// The display's mode is read on a thread of its own: the present thread cannot wait for the system.
struct RefreshReader {
    read: Arc<Mutex<Option<Refresh>>>,
}

impl RefreshReader {
    fn start(target: Target) -> Self {
        let read = Arc::new(Mutex::new(None));
        let waiting = Arc::downgrade(&read);
        let _ = std::thread::Builder::new()
            .name("display-mode".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(REFRESH_READ);
                    let Some(read) = waiting.upgrade() else {
                        break;
                    };
                    let refresh = refresh_of(target);
                    if refresh.is_some() {
                        *read.lock().unwrap() = refresh;
                    }
                }
            });
        Self { read }
    }

    fn take(&self) -> Option<Refresh> {
        self.read.lock().unwrap().take()
    }
}

fn refresh_of(target: Target) -> Option<Refresh> {
    let hz = target.refresh_hz();
    (hz != 0).then(|| (hz, target.refresh_period()))
}

#[cfg(test)]
pub(crate) static SHOW_TO_CAPTURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct Timer {
    timer: Option<Owned<HANDLE>>,
}

impl Timer {
    fn new() -> Self {
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
            .map(|timer| Owned::new(timer))
        };
        Self { timer }
    }

    fn sleep(&self, delay: Duration) {
        unsafe {
            let relative = -(delay.as_nanos() as i64 / 100).max(1);
            if let Some(timer) = self.timer.as_ref()
                && SetWaitableTimer(**timer, &relative, 0, None, None, false).is_ok()
            {
                WaitForSingleObject(**timer, 50);
            } else {
                std::thread::sleep(delay);
            }
        }
    }

    fn sleep_or(&self, delay: Duration, signal: HANDLE) {
        unsafe {
            let relative = -(delay.as_nanos() as i64 / 100).max(1);
            if let Some(timer) = self.timer.as_ref()
                && SetWaitableTimer(**timer, &relative, 0, None, None, false).is_ok()
            {
                if signal.is_invalid() {
                    WaitForSingleObject(**timer, 50);
                } else {
                    WaitForMultipleObjects(&[**timer, signal], false, 50);
                }
            } else if signal.is_invalid() {
                std::thread::sleep(delay);
            } else {
                WaitForSingleObject(signal, delay.as_millis().max(1) as u32);
            }
        }
    }

    fn wait(&self, delay: Duration) {
        unsafe {
            let relative = -(delay.as_nanos() as i64 / 100).max(1);
            if let Some(timer) = self.timer.as_ref()
                && SetWaitableTimer(**timer, &relative, 0, None, None, false).is_ok()
            {
                MsgWaitForMultipleObjectsEx(Some(&[**timer]), 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else {
                MsgWaitForMultipleObjectsEx(
                    None,
                    delay.as_millis().max(1) as u32,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
    }
}

pub(crate) fn run(
    target: Target,
    shared: &Arc<Shared>,
    preview: bool,
    tearing: bool,
    debug: &AtomicBool,
    capture_finished: impl Fn() -> bool,
) -> Result<()> {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let mut bounds = target
        .bounds()
        .context("The capture source is no longer visible.")?;
    let parts = !preview && shared.follows_video();
    let (window, mut presenter) = open_output(target, bounds, preview, tearing, parts)?;
    let handle = window.0;
    if matches!(presenter, Presenter::Gdi) {
        // it draws whole pictures only
        shared.stop_following_video();
    }
    let mut vblank = VBlank::new(target.monitor());
    let timer = Timer::new();
    let mut hz = target.refresh_hz();
    let mut exact_period = target.refresh_period();
    let refresh = (!preview).then(|| RefreshReader::start(target));
    shared.refresh_hz.store(hz, Ordering::Relaxed);
    shared.log(
        "info",
        "present.started",
        format!(
            "{}; {hz} Hz; vblank={}",
            presenter.name(),
            if vblank.wait() { "yes" } else { "timer" }
        ),
    );
    let mut shown: Option<(usize, u64)> = None;
    let mut page_shown: Option<(usize, u64)> = None;
    let mut current: Option<(Picture, bool)> = None;
    let mut visible = preview;
    let mut message = MSG::default();
    let mut check_layout = Instant::now();
    let mut next_hud = Instant::now();
    let mut hud: Option<OutputWindow> = None;
    let mut backdrop = hud::Backdrop::default();
    let mut readout = hud::Readout::default();
    let mut overlay_on = false;
    let mut overlay_changed = false;
    let mut next_log = Instant::now();
    let mut last_status = "";
    let mut next_sample = Instant::now() + Duration::from_secs(10);
    let mut hud_failed = false;
    let mut next_tick = Instant::now();
    let may_tear = matches!(&presenter, Presenter::Flip(flip) if flip.tearing());
    let mut tearing;
    let may_uncap = may_tear && uncapped();
    let mut uncapped;
    let mut ways = [0_u32; 3];
    let mut way = hud::Way {
        mode: None,
        tearing: may_tear,
        gdi: matches!(presenter, Presenter::Gdi),
    };
    let mut painter: Option<hud::Painter> = None;
    let mut past_composition = false;
    let mut composition = PastComposition::default();
    let poll_setting = std::env::var("FLYHIGHSCALING_POLL");
    let polls = poll_setting.as_deref() != Ok("0");
    let always_polls = poll_setting.as_deref() == Ok("always");
    let mut polled;
    let mut steady = Steady::default();
    let mut composed_since: Option<Instant> = None;
    let mut lookout = cover::Lookout::default();
    let mut last_poll = Instant::now();
    let mut stepping = aside::Aside::new(Instant::now());
    let mut aside = false;
    let mut view = View::default();
    let mut seen = View::default();
    let mut placed = bounds;
    let mut joining: Option<(Instant, Instant)> = None;
    let mut alpha_set = 255_u8;
    let mut pointer = cursor::Cursor::new();
    let mut pointer_drawn = false;

    while !shared.stopped() {
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if !IsWindow(Some(handle)).as_bool() {
                shared.preview_closed();
                return Ok(());
            }
        }
        if Instant::now() >= check_layout {
            if capture_finished() {
                break;
            }
            let Some(new_bounds) = target.bounds() else {
                break;
            };
            if shared.follows_video() {
                shared.video_window(target.fullscreen());
            }
            let now_seen = shared.video_view(Instant::now());
            if now_seen != seen {
                seen = now_seen;
                shared.log("info", "video.area", describe(seen));
                if preview {
                    // the video is some frames behind the page here too
                    joining = (shared.page())
                        .filter(|_| view.hidden && !seen.hidden)
                        .map(|page| (Instant::now() + CATCHES_UP, page.arrived));
                    shown = None;
                }
                // a hidden output keeps its place
                view.hidden = seen.hidden;
                if !seen.hidden && seen.area != view.area {
                    view.area = seen.area;
                    shown = None;
                }
            }
            if !preview {
                if view.hidden {
                    stepping.leave();
                }
                let layered = matches!(&presenter, Presenter::Flip(flip) if flip.layered());
                let place = part_of(new_bounds, view.area.filter(|_| !layered));
                let moved = placed != place;
                if aside::window_moves(target, new_bounds) {
                    stepping.moving(Instant::now());
                }
                position_overlay(handle, target, place, moved)?;
                let waiting = refresh.as_ref().and_then(RefreshReader::take);
                let read = if moved { refresh_of(target) } else { waiting };
                if let Some(read) = read
                    && read != (hz, exact_period)
                {
                    (hz, exact_period) = read;
                    shared.refresh_hz.store(hz, Ordering::Relaxed);
                    vblank = VBlank::new(target.monitor());
                }
                if moved {
                    let monitor = target.monitor();
                    if monitor != vblank.monitor {
                        vblank = VBlank::new(monitor);
                    }
                    shown = None;
                }
                bounds = new_bounds;
                placed = place;
            }
            check_layout = Instant::now() + Duration::from_millis(16);
        }

        let period =
            exact_period.unwrap_or_else(|| Duration::from_secs_f64(1.0 / f64::from(hz.max(30))));
        polled = false;
        // a video waits for its lookahead anyway: a frame sent in the middle of a refresh gains nothing and tears
        tearing = may_tear && !shared.follows_video();
        uncapped = may_uncap && tearing;
        way.tearing = tearing;
        if let Presenter::Flip(flip) = &mut presenter {
            flip.set_tears(tearing);
        }
        let uncapped_tick = if uncapped && past_composition {
            shared.uncapped_tick()
        } else {
            None
        };
        let tears = tearing && (past_composition || always_polls);
        let wanted = shared
            .steady_factor(hz, past_composition, steady.held)
            .filter(|_| !preview && matches!(target, Target::Window(_)));
        let factor = steady.follow(wanted, Instant::now());
        if past_composition || tears || wanted.is_none() {
            composed_since = None;
        } else {
            composed_since.get_or_insert_with(Instant::now);
        }
        let early =
            factor.is_some() && composed_since.is_some_and(|since| since.elapsed() >= ROOM_FOR);
        let polling = (tears || early) && polls && uncapped_tick.is_none();
        shared.set_polling(crate::session::Polling {
            gap: polling.then(|| {
                if early {
                    period.mul_f64(LEAST_GAP)
                } else {
                    Duration::ZERO
                }
            }),
            steady: factor.unwrap_or_default(),
        });
        if let Some(tick) = uncapped_tick {
            let now = Instant::now();
            next_tick = if next_tick + tick < now {
                now
            } else {
                next_tick + tick
            };
            timer.sleep(next_tick.saturating_duration_since(now));
        } else if polling {
            let now = Instant::now();
            if now < next_tick {
                let due = shared.next_due().filter(|&due| due > last_poll);
                let wake = due.map_or(next_tick, |due| due.min(next_tick));
                timer.sleep_or(
                    wake.saturating_duration_since(now),
                    shared.generated_signal.handle(),
                );
            }
            let now = Instant::now();
            polled = now < next_tick;
            if polled {
                last_poll = now;
            } else {
                next_tick = if next_tick + period < now {
                    now
                } else {
                    next_tick + period
                };
            }
        } else if tearing && past_composition {
            let now = Instant::now();
            next_tick = if next_tick + period < now {
                now
            } else {
                next_tick + period
            };
            timer.sleep(next_tick.saturating_duration_since(now));
        } else if vblank.wait() {
            let period = vblank
                .period()
                .map_or(period, |measured| measured.min(period));
            let lead = (PRESENT_LEAD + shared.warp_lead())
                .min(period.saturating_sub(Duration::from_micros(500)));
            timer.sleep(period.saturating_sub(lead));
        } else {
            timer.wait(period);
        }
        let now = Instant::now();
        let mut joins = false;
        if !preview && visible && shared.failed() {
            unsafe {
                let _ = ShowWindow(handle, SW_HIDE);
            }
            visible = false;
        }
        let next = if polled {
            match shared.poll(now) {
                Some(next) => Some(next),
                None => continue,
            }
        } else {
            shared.output(now, preview)
        };
        // the preview has no window under it that shows the page
        let page = (preview && shared.follows_video())
            .then(|| shared.page())
            .flatten();
        let next = match &page {
            Some(page) if view.hidden => Some((page.clone(), false)),
            _ => next,
        };
        let page_key = page.as_ref().map(|page| page.pixels.key());
        overlay_changed |= page_key != page_shown;
        let fresh = next
            .as_ref()
            .is_some_and(|(frame, _)| shown != Some(frame.pixels.key()));
        let made = fresh && next.as_ref().is_some_and(|(_, generated)| *generated);
        // the output is some frames behind the window it comes back over: it stands still until it has caught up, or
        // the picture would jump back
        let waits = match (joining, &next) {
            (Some((until, _)), _) if now >= until => {
                joining = None;
                false
            }
            (Some((_, from)), Some((frame, _))) if frame.arrived >= from => {
                joining = None;
                false
            }
            (Some(_), _) => true,
            (None, _) => false,
        };
        let fresh = fresh && !waits;
        if let Some(next) = next.filter(|_| !waits) {
            current = Some(next);
        }
        let warped = current
            .as_ref()
            .and_then(|(frame, generated)| Some((shared.warp(frame)?, *generated && fresh)));
        let for_overlay = warped.is_none() && !fresh;
        if warped.is_some() || made {
            stepping.made(now);
        } else if fresh {
            stepping.native(now);
        }
        if !preview && stepping.now(now) != aside {
            aside = !aside;
            next_hud = now;
            joining = None;
            joins = !aside && shared.follows_video();
            if joins && let Some(latest) = shared.latest() {
                joining = Some((now + CATCHES_UP, latest.arrived));
                current = Some((latest, false));
                overlay_changed = true;
                stepping.join();
            }
        }
        let alpha = stepping.alpha(aside, now);
        // not before the window has that picture
        if !preview && alpha != alpha_set && !joins {
            alpha_set = alpha;
            let layered = matches!(&presenter, Presenter::Flip(flip) if flip.layered());
            unsafe {
                // the layer fades by itself, together with the part it shows
                let alpha = if layered && alpha > 0 { 255 } else { alpha };
                let _ = SetLayeredWindowAttributes(handle, COLORREF(0), alpha, LWA_ALPHA);
            }
        }
        if let Presenter::Flip(flip) = &mut presenter {
            let size = current
                .as_ref()
                .filter(|_| !preview && !aside && visible && !flip.cursor_failed)
                .filter(|_| view.area.is_none())
                .map(|(frame, _)| (frame.width, frame.height));
            let (drawn, changed) = pointer.tick(handle, target, bounds, size, now);
            if drawn.is_some() != pointer_drawn {
                pointer_drawn = drawn.is_some();
                shared.log(
                    "info",
                    "present.cursor",
                    if pointer_drawn {
                        "in the frame"
                    } else {
                        "of the system"
                    },
                );
            }
            flip.set_cursor(drawn);
            overlay_changed |= changed;
        }
        let draw = match warped {
            Some(warped) => Some(warped),
            None if fresh || overlay_changed => current.clone(),
            None => None,
        };
        if let Some((frame, generated)) = draw {
            let key = current
                .as_ref()
                .map_or_else(|| frame.pixels.key(), |(current, _)| current.pixels.key());
            let draw_started = Instant::now();
            if !visible && matches!(presenter, Presenter::Gdi) {
                unsafe {
                    let _ = ShowWindow(handle, SW_SHOWNOACTIVATE);
                }
                visible = true;
            }
            let shows = Shows {
                area: view.area.filter(|_| !(preview && view.hidden)),
                page: page.as_ref(),
                layered: matches!(&presenter, Presenter::Flip(flip) if flip.layered()),
                borders: match shared.follows_video() {
                    true if preview && view.hidden => Borders::None,
                    true => Borders::Video,
                    false => Borders::Whole,
                },
            };
            if presenter.draw(handle, &frame, shows)? {
                if !visible {
                    unsafe {
                        let _ = ShowWindow(handle, SW_SHOWNOACTIVATE);
                    }
                    visible = true;
                }
                if !for_overlay {
                    shared.presented(
                        generated,
                        fresh,
                        frame.arrived,
                        draw_started,
                        frame.sequence,
                    );
                }
                if let Presenter::Flip(flip) = &mut presenter {
                    if let Some(lag) = flip.display_lag() {
                        shared.displayed(lag);
                    }
                    let mode = flip.presentation_mode();
                    way.mode = mode.or(way.mode);
                    if let Some(mode) = mode {
                        pointer.mode(mode, now);
                    }
                    past_composition = composition.sample(mode);
                    if let Some(count) = mode.and_then(|m| ways.get_mut(m as usize)) {
                        *count += 1;
                        shared.shown_by(mode.unwrap_or_default() as usize);
                    }
                }
            }
            shown = Some(key);
            page_shown = page_key;
            overlay_changed = false;
        }
        if let Presenter::Flip(flip) = &mut presenter
            && flip.layered()
        {
            let part = part_of(bounds, view.area);
            let size = (bounds.right - bounds.left, bounds.bottom - bounds.top);
            flip.see(
                RECT {
                    left: part.left - bounds.left,
                    top: part.top - bounds.top,
                    right: part.right - bounds.left,
                    bottom: part.bottom - bounds.top,
                },
                (size.0.max(1) as u32, size.1.max(1) as u32),
                alpha_set,
            )?;
        }

        if !preview
            && let Target::Window(game) = target
            && unsafe { GetForegroundWindow() }.0 as isize == game
            && lookout.due(now)
        {
            // one that is out of the way or covers a part of the window goes through DWM by itself
            let whole = !shared.follows_video() || (!aside && view.area.is_none());
            if way.mode == Some(0) && visible && whole {
                let (shared, window) = (shared.clone(), handle.0 as isize);
                lookout.look(move || {
                    let programs = covering(HWND(window as _), placed);
                    shared.cover.see(programs, Instant::now());
                });
            } else {
                shared.cover.see(Vec::new(), now);
            }
        }

        if now >= next_log {
            let status = shared.playback_status();
            if status != last_status || now >= next_sample {
                let changed = status != last_status;
                let [composed, plane, direct] = ways;
                let (shared, window) = (shared.clone(), handle.0 as isize);
                let full = debug.load(Ordering::Relaxed);
                let _ = std::thread::Builder::new()
                    .name("present-log".into())
                    .spawn(move || {
                        let (fps, timings, gaps) = shared.diagnostics();
                        shared.log(
                            "info",
                            if changed {
                                "playback.changed"
                            } else {
                                "playback.sample"
                            },
                            format!(
                                "{status}; {hz} Hz; {fps}; {timings}; {gaps}; \
                                 screen: composed {composed} · plane {plane} · direct {direct}"
                            ),
                        );
                        if composed > plane + direct {
                            let above: Vec<String> = windows_above(HWND(window as _), placed)
                                .iter()
                                .map(Above::line)
                                .collect();
                            let above = if above.is_empty() {
                                "nothing above".into()
                            } else {
                                above.join(", ")
                            };
                            shared.log("info", "present.composed", above);
                        }
                        let report = shared.pacer_report();
                        if let Some(line) = report.as_deref().and_then(pacer_summary) {
                            shared.log("info", "pacer.sample", line);
                            shared.log("info", "latency.sample", shared.latency());
                        }
                        if full || shared.recorder().is_some() {
                            if let Some(report) = report {
                                shared.log("info", "pacer.report", report);
                            }
                            if let Some(observer) = &shared.zones
                                && let Some(report) = observer.report()
                            {
                                let zones = report
                                    .zones
                                    .iter()
                                    .map(|z| format!("{:?} @ {:.1}", z.rect, z.changes_hz))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                shared.log("info", "zones.sample", format!(
                                    "grid={COLS}x{ROWS} samples_hz={:.1} gpu={} ring_full={} observer_missed={} missing_pts={} pts_behind={} zones=[{zones}]",
                                    report.sampled_hz, report.gpu, observer.gpu_drops.load(Ordering::Relaxed), observer.missed.load(Ordering::Relaxed), observer.missing_pts.load(Ordering::Relaxed), observer.behind.load(Ordering::Relaxed)
                                ));
                            }
                        }
                    });
                ways = [0; 3];
                last_status = status;
                next_sample = now + Duration::from_secs(10);
            }
            next_log = now + Duration::from_millis(750);
        }
        let full = debug.load(Ordering::Relaxed);
        // over a browser it keeps its own window: the output comes and goes with the videos
        let in_frame = matches!(presenter, Presenter::Flip(_))
            && !aside
            && (preview || !shared.follows_video());
        if !in_frame && painter.take().is_some() && overlay_on {
            presenter.set_overlay(None);
            overlay_on = false;
            overlay_changed = true;
        }
        if (full || COUNTER.load(Ordering::Relaxed)) && !hud_failed {
            if !in_frame && hud.is_none() {
                match open_hud() {
                    Ok(window) => hud = Some(window),
                    Err(error) => {
                        shared.log("warn", "debug_overlay.failed", format!("{error:#}"));
                        hud_failed = true;
                    }
                }
                next_hud = now;
            }
            if in_frame && painter.is_none() {
                painter = Some(hud::Painter::start(shared.clone()));
            }
            if let Some(image) = painter.as_ref().and_then(hud::Painter::take) {
                presenter.set_overlay(Some(image));
                hud = None;
                overlay_on = true;
                overlay_changed = true;
            }
            if now >= next_hud {
                let mut area = bounds;
                if preview {
                    unsafe {
                        GetWindowRect(handle, &mut area)?;
                    }
                }
                let shown = current.as_ref().map(|(frame, _)| frame);
                let mut every = Duration::from_millis(330);
                if let Some(painter) = &painter {
                    if hud::follows_picture() {
                        hud::sample_backdrop(handle, area, shared, &mut backdrop, shown, full);
                    }
                    if let Some(frame) = shown {
                        painter.show(hud::Scene {
                            output: handle.0 as isize,
                            bounds: area,
                            frame: (frame.width, frame.height),
                            hz,
                            full,
                            way,
                            uncapped,
                            dark: backdrop.dark,
                        });
                    }
                } else if let Some(window) = &hud {
                    match hud::update(
                        window.0,
                        handle,
                        area,
                        hz,
                        shared,
                        &mut backdrop,
                        shown,
                        &mut readout,
                        full,
                        way,
                        uncapped,
                        aside,
                    ) {
                        Ok(turning) => {
                            if turning {
                                every = Duration::from_millis(33);
                            }
                        }
                        Err(error) => {
                            shared.log("warn", "debug_overlay.failed", format!("{error:#}"));
                            hud_failed = true;
                        }
                    }
                }
                next_hud = now + every;
            }
        } else {
            hud = None;
            painter = None;
            if overlay_on {
                presenter.set_overlay(None);
                overlay_on = false;
                overlay_changed = true;
            }
            if !full && !COUNTER.load(Ordering::Relaxed) {
                hud_failed = false;
            }
        }
    }
    Ok(())
}

fn part_of(bounds: RECT, area: Option<Part>) -> RECT {
    let Some(area) = area else {
        return bounds;
    };
    let size = |from: i32, to: i32| (to - from).max(0) as u32;
    let (left, top, right, bottom) = area.pixels((
        size(bounds.left, bounds.right),
        size(bounds.top, bounds.bottom),
    ));
    RECT {
        left: bounds.left + left as i32,
        top: bounds.top + top as i32,
        right: bounds.left + right as i32,
        bottom: bounds.top + bottom as i32,
    }
}

fn describe(view: View) -> String {
    match view {
        View { hidden: true, .. } => "none: the window itself is shown".into(),
        View { area: None, .. } => "the whole window".into(),
        View {
            area: Some(area), ..
        } => format!(
            "{}..{} of {}, {}..{} of {}",
            area.left, area.right, area.of.0, area.top, area.bottom, area.of.1
        ),
    }
}

fn position_overlay(window: HWND, target: Target, bounds: RECT, moved: bool) -> Result<()> {
    let (after, order_changed) = unsafe {
        match target {
            Target::Monitor(_) => (HWND_TOPMOST, false),
            Target::Window(raw) => {
                let source = HWND(raw as _);
                let topmost =
                    |handle| GetWindowLongPtrW(handle, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
                match GetWindow(source, GW_HWNDPREV).ok() {
                    Some(previous) if previous == window => (HWND_TOP, false),
                    Some(previous) if topmost(previous) == topmost(source) => (previous, true),
                    _ if topmost(source) => (HWND_TOPMOST, true),
                    _ if topmost(window) => (HWND_NOTOPMOST, true),
                    _ => (HWND_TOP, true),
                }
            }
        }
    };
    if moved || order_changed {
        let flags = SWP_NOACTIVATE
            | SWP_NOOWNERZORDER
            | if !order_changed {
                SWP_NOZORDER
            } else {
                SET_WINDOW_POS_FLAGS(0)
            }
            | if !moved {
                SWP_NOMOVE | SWP_NOSIZE
            } else {
                SET_WINDOW_POS_FLAGS(0)
            };
        unsafe {
            SetWindowPos(
                window,
                Some(after),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                flags,
            )?;
        }
    }
    Ok(())
}

fn open_window(
    target: Target,
    bounds: RECT,
    preview: bool,
    swap_chain: bool,
) -> Result<OutputWindow> {
    static CLASS: OnceLock<u16> = OnceLock::new();
    let class = w!("FlyHighScalingOutput");
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let atom = CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(window_proc),
                ..Default::default()
            })
        });
        ensure!(*atom != 0, "Could not register the output window class.");

        let surface = if swap_chain {
            WS_EX_NOREDIRECTIONBITMAP
        } else {
            WINDOW_EX_STYLE(0)
        };
        let (style, extended, rect) = if preview {
            (
                WS_OVERLAPPEDWINDOW,
                surface,
                RECT {
                    left: CW_USEDEFAULT,
                    top: CW_USEDEFAULT,
                    right: 960,
                    bottom: 540,
                },
            )
        } else {
            #[cfg(test)]
            let layered = if std::env::var("FLYHIGHSCALING_TEST_LAYERED").as_deref() == Ok("0") {
                WINDOW_EX_STYLE(0)
            } else {
                WS_EX_LAYERED
            };
            #[cfg(not(test))]
            let layered = WS_EX_LAYERED;
            (
                WS_POPUP,
                surface
                    | layered
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | if matches!(target, Target::Monitor(_)) {
                        WS_EX_TOPMOST
                    } else {
                        WINDOW_EX_STYLE(0)
                    }
                    | WS_EX_TOOLWINDOW,
                bounds,
            )
        };
        let (width, height) = if preview {
            (rect.right, rect.bottom)
        } else {
            (rect.right - rect.left, rect.bottom - rect.top)
        };

        let window = OutputWindow(CreateWindowExW(
            extended,
            class,
            w!("FlyHighScaling Output"),
            style,
            rect.left,
            rect.top,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?);
        if !preview && extended.contains(WS_EX_LAYERED) {
            SetLayeredWindowAttributes(window.0, COLORREF(0), 255, LWA_ALPHA)?;
        }
        #[cfg(test)]
        let excluded = !SHOW_TO_CAPTURE.load(Ordering::Relaxed)
            && std::env::var("FLYHIGHSCALING_TEST_EXCLUDE").as_deref() != Ok("0");
        #[cfg(not(test))]
        let excluded = true;
        if excluded {
            SetWindowDisplayAffinity(window.0, WDA_EXCLUDEFROMCAPTURE)
                .context("Windows refused to exclude the output from screen capture.")?;
        }
        if preview {
            let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
        }
        Ok(window)
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint_info = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint_info);
                PAINT.with_borrow(|current| {
                    let Some((width, height, pixels)) = current.as_ref() else {
                        return;
                    };
                    let (width, height) = (*width, *height);
                    let mut area = RECT::default();
                    if GetClientRect(window, &mut area).is_ok() {
                        let bitmap = BITMAPINFO {
                            bmiHeader: BITMAPINFOHEADER {
                                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                biWidth: width as i32,
                                biHeight: -(height as i32),
                                biPlanes: 1,
                                biBitCount: 32,
                                biCompression: BI_RGB.0,
                                ..Default::default()
                            },
                            ..Default::default()
                        };
                        let same_size = (area.right, area.bottom) == (width as i32, height as i32);
                        SetStretchBltMode(dc, if same_size { COLORONCOLOR } else { HALFTONE });
                        if !same_size {
                            let _ = SetBrushOrgEx(dc, 0, 0, None);
                        }
                        let lines = StretchDIBits(
                            dc,
                            0,
                            0,
                            area.right,
                            area.bottom,
                            0,
                            0,
                            width as i32,
                            height as i32,
                            Some(pixels.as_ptr().cast()),
                            &bitmap,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                        DRAWN.set(lines > 0);
                    }
                });
                let _ = EndPaint(window, &paint_info);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

fn open_hud() -> Result<OutputWindow> {
    static CLASS: OnceLock<u16> = OnceLock::new();
    let class = w!("FlyHighScalingDiagnostics");
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        ensure!(
            *CLASS.get_or_init(|| RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(hud::window_proc),
                ..Default::default()
            })) != 0,
            "Could not register the debug overlay."
        );
        let hud = OutputWindow(CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class,
            w!("FlyHighScaling Debug"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?);
        SetWindowDisplayAffinity(hud.0, WDA_EXCLUDEFROMCAPTURE)?;
        Ok(hud)
    }
}

#[cfg(test)]
mod tests;
