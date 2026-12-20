use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, OnceLock,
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
    capture::{Target, period_or},
    session::{Picture, Shared},
    zones::{COLS, ROWS},
};

mod flip;
mod hud;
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

use flip::{Flip, VBlank};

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

    fn draw(&mut self, window: HWND, frame: &Picture) -> Result<bool> {
        match self {
            Self::Flip(flip) => flip.draw(window, frame).map(|()| true),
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
) -> Result<(OutputWindow, Presenter)> {
    if std::env::var_os("FLYHIGHSCALING_GDI").is_none() {
        match open_window(target, bounds, preview, true)
            .and_then(|window| Flip::new(tearing).map(|flip| (window, flip)))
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

fn windows_above(window: HWND, area: RECT) -> Vec<String> {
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
                let exe = crate::capture::application_path(process)
                    .and_then(|path| path.rsplit('\\').next().map(str::to_owned))
                    .unwrap_or_else(|| format!("pid {process}"));
                found.push(format!(
                    "{exe} · {} · {}×{}",
                    String::from_utf16_lossy(&class[..length]),
                    rect.right - rect.left,
                    rect.bottom - rect.top
                ));
            }
            above = GetWindow(next, GW_HWNDPREV);
        }
    }
    if found.is_empty() {
        found.push("nothing above".into());
    }
    found
}

const PRESENT_LEAD: Duration = Duration::from_millis(1);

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
    // MMCSS first, then the priority this thread always had: the
    // registration reserves CPU share, the explicit priority keeps
    // the present wake-up ahead of ordinary work.
    let _mmcss = crate::mmcss::games();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let mut bounds = target
        .bounds()
        .context("The capture source is no longer visible.")?;
    let (window, mut presenter) = open_output(target, bounds, preview, tearing)?;
    let handle = window.0;
    let mut vblank = VBlank::new(target.monitor());
    let timer = Timer::new();
    let mut hz = target.refresh_hz();
    let mut exact_period = target.refresh_period();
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
    let mut current: Option<(Picture, bool)> = None;
    let mut stream_generation = shared.stream_generation();
    let mut visible = preview;
    let mut message = MSG::default();
    let mut check_layout = Instant::now();
    let mut check_bounds = Instant::now();
    let mut next_priority = Instant::now();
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
    let tearing = matches!(&presenter, Presenter::Flip(flip) if flip.tearing());
    let uncapped = tearing && uncapped();
    let mut ways = [0_u32; 3];
    let mut way = hud::Way {
        mode: None,
        tearing,
        gdi: matches!(presenter, Presenter::Gdi),
    };
    let mut painter: Option<hud::Painter> = None;
    let mut past_composition = false;
    // Hysteresis streaks: a single direct-flip sample (or a single
    // composed one) must not flip the pacing mode back and forth.
    let mut past_streak = 0_u32;
    let mut composed_streak = 0_u32;
    let mut composed_known = false;
    let mut stats_every = 0_u32;
    let poll_setting = std::env::var("FLYHIGHSCALING_POLL");
    let polls = poll_setting.as_deref() != Ok("0");
    let always_polls = tearing && poll_setting.as_deref() == Ok("always");
    let mut polled;
    let mut last_poll = Instant::now();
    let mut last_warp: Option<Instant> = None;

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
                return Ok(());
            }
        }
        if Instant::now() >= next_priority {
            shared.adapt_gpu_priority();
            next_priority = Instant::now() + Duration::from_millis(500);
        }
        if Instant::now() >= check_layout {
            if capture_finished() {
                break;
            }
            check_layout = Instant::now() + Duration::from_millis(16);
            if Instant::now() >= check_bounds {
                let Some(new_bounds) = target.bounds() else {
                    break;
                };
                if !preview {
                    position_overlay(handle, target, new_bounds, bounds != new_bounds)?;
                    // Refresh rate changes without a bounds change
                    // (60 -> 360 Hz on the same monitor): re-read it
                    // on every bounds check, or polling ticks and the
                    // pacer keep the old period for the whole session.
                    // 0 is a failed query mid mode-change, not a
                    // refresh rate; keep the old one until a real
                    // value reads back.
                    let new_hz = match target.refresh_hz() {
                        0 => hz,
                        read => read,
                    };
                    // The exact period rides along: a 59.94 -> 60.00
                    // mode switch keeps the integer rate, so only
                    // this sees it. A failed query keeps the old
                    // period, like the 0 above.
                    let new_exact = target.refresh_period().or(exact_period);
                    let exact_changed = new_exact != exact_period;
                    exact_period = new_exact;
                    if bounds != new_bounds || new_hz != hz || exact_changed {
                        let hz_changed = new_hz != hz;
                        hz = new_hz;
                        if hz_changed {
                            shared.refresh_changed(hz);
                        }
                        let monitor = target.monitor();
                        // A refresh change on the same monitor also
                        // resets the measured period: the stale
                        // median wins the min() for ~16 vblanks and
                        // every present lands a refresh late. An
                        // exact-only change needs the same reset but
                        // is not a refresh change for the session:
                        // its integer rate never moved.
                        if monitor != vblank.monitor || hz_changed || exact_changed {
                            vblank = VBlank::new(monitor);
                        }
                        shown = None;
                    }
                    bounds = new_bounds;
                }
                // A window overlay must follow its window and hold
                // its place in the z-order, so it is checked every
                // 16 ms. A monitor's bounds only move on a display
                // change, and a preview follows nothing: both are
                // checked a few times a second instead. Capture
                // ending is still noticed on the 16 ms tick above.
                let every = if preview || matches!(target, Target::Monitor(_)) {
                    Duration::from_millis(250)
                } else {
                    Duration::from_millis(16)
                };
                check_bounds = Instant::now() + every;
            }
        }

        let period = period_or(exact_period, hz);
        polled = false;
        let uncapped_tick = if uncapped && past_composition {
            shared.uncapped_tick()
        } else {
            None
        };
        let polling =
            tearing && (past_composition || always_polls) && polls && uncapped_tick.is_none();
        shared.set_polling(polling);
        if let Some(tick) = uncapped_tick {
            let now = Instant::now();
            next_tick = if next_tick + tick < now {
                now
            } else {
                next_tick + tick
            };
            // The 1 ms grid is a cap, not a schedule: a frame that
            // lands just after a tick should not wait out the rest
            // of it. Wake on the generated signal like polling does.
            timer.sleep_or(
                next_tick.saturating_duration_since(now),
                shared.generated_signal.handle(),
            );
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
            // Direct flip wants the frame just before vblank. A composed
            // frame presented 1 ms before vblank misses DWM's sampling for
            // that refresh and shows a whole period later, so composed
            // output presents a quarter period early instead.
            let base_lead = if composed_known {
                (period / 4).max(PRESENT_LEAD)
            } else {
                PRESENT_LEAD
            };
            let lead = (base_lead + shared.warp_lead())
                .min(period.saturating_sub(Duration::from_micros(500)));
            // Sleep to an absolute deadline: a relative period sleep after
            // WaitForVBlank returns late shifts every present past vblank.
            let deadline = vblank.last().map(|at| at + period.saturating_sub(lead));
            match deadline {
                Some(at) => timer.sleep(at.saturating_duration_since(Instant::now())),
                None => timer.sleep(period.saturating_sub(lead)),
            }
        } else {
            timer.wait(period);
        }
        if shared.stopped() {
            break;
        }
        // A rebuild kills the stream current came from; warping it
        // into the new stream can address another frame's slot.
        if shared.stream_generation() != stream_generation {
            stream_generation = shared.stream_generation();
            current = None;
            shown = None;
        }
        let now = Instant::now();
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
        let fresh = next
            .as_ref()
            .is_some_and(|(frame, _)| shown != Some(frame.pixels.key()));
        if let Some(next) = next {
            current = Some(next);
        }
        // The uncapped tick runs every millisecond, and warping on
        // every tick would queue warp GPU work and GENERATION lock
        // waits far past anything the display can show. Cap successful
        // warps at twice the refresh rate there; a skipped tick still
        // draws a fresh frame unwarped, and the next due tick warps it.
        let warp_due = uncapped_tick.is_none()
            || last_warp.is_none_or(|at| now.duration_since(at) >= period / 2);
        let warped = if warp_due {
            current
                .as_ref()
                .and_then(|(frame, generated)| Some((shared.warp(frame)?, *generated && fresh)))
        } else {
            None
        };
        if warped.is_some() {
            last_warp = Some(now);
        }
        let for_overlay = warped.is_none() && !fresh;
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
            if presenter.draw(handle, &frame)? {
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
                    // Frame statistics are DXGI calls plus locks on the
                    // present thread; sample display lag when something
                    // reads the numbers, and periodically otherwise.
                    stats_every += 1;
                    let wanted = debug.load(Ordering::Relaxed)
                        || COUNTER.load(Ordering::Relaxed)
                        || shared.recorder().is_some()
                        || stats_every.is_multiple_of(30);
                    // With tearing the composition mode decides polling,
                    // so sample it on every present; display lag keeps
                    // the cheaper cadence.
                    if wanted || tearing {
                        if wanted && let Some(lag) = flip.display_lag() {
                            shared.displayed(lag);
                        }
                        let mode = flip.presentation_mode();
                        way.mode = mode.or(way.mode);
                        match mode {
                            // 1 is OVERLAY (past composition). 2/3 are
                            // NONE/COMPOSITION_FAILURE, also returned
                            // after a statistics disjoint: unknown, not
                            // direct flip, so they move no streak.
                            Some(1) => {
                                past_streak += 1;
                                composed_streak = 0;
                                if past_streak >= 3 {
                                    past_composition = true;
                                }
                            }
                            Some(0) => {
                                composed_streak += 1;
                                past_streak = 0;
                                if composed_streak >= 3 {
                                    past_composition = false;
                                }
                            }
                            _ => {}
                        }
                        // A transient unknown mode must not drop the lead
                        // back to the direct-flip timing for a refresh.
                        if let Some(mode @ (0 | 1)) = mode {
                            composed_known = mode == 0;
                        }
                        if wanted && let Some(count) = mode.and_then(|m| ways.get_mut(m as usize)) {
                            *count += 1;
                            shared.shown_by(mode.unwrap_or_default() as usize);
                        }
                    }
                }
            }
            shown = Some(key);
            overlay_changed = false;
        }

        if now >= next_log {
            let status = shared.playback_status();
            if status != last_status || now >= next_sample {
                // Diagnostics sort and format under locks and call into the
                // engine for a JSON report: none of that belongs on the
                // present thread between vblank slots.
                let (shared, debug) = (shared.clone(), debug.load(Ordering::Relaxed));
                let (window, changed) = (handle.0 as isize, status != last_status);
                // The closure takes the counts; the loop starts a fresh
                // window. (Resetting the shadowed copy reset nothing.)
                let taken = ways;
                ways = [0; 3];
                let _ = std::thread::Builder::new()
                    .name("present-log".into())
                    .spawn(move || {
                        let (fps, timings, gaps) = shared.diagnostics();
                        let [composed, plane, direct] = taken;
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
                            let above = windows_above(HWND(window as _), bounds).join(", ");
                            shared.log("info", "present.composed", above);
                        }
                        // One report string for both log lines; the
                        // cache makes the second ask free, but there
                        // is no reason to ask twice.
                        let report = shared.pacer_report();
                        if let Some(line) = report.as_deref().and_then(pacer_summary) {
                            shared.log("info", "pacer.sample", line);
                            shared.log("info", "latency.sample", shared.latency());
                        }
                        if debug || shared.recorder().is_some() {
                            if let Some(report) = &report {
                                shared.log("info", "pacer.report", &**report);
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
                last_status = status;
                next_sample = now + Duration::from_secs(10);
            }
            next_log = now + Duration::from_millis(750);
        }
        let full = debug.load(Ordering::Relaxed);
        let in_frame = matches!(presenter, Presenter::Flip(_));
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

fn position_overlay(window: HWND, target: Target, bounds: RECT, moved: bool) -> Result<()> {
    let (after, order_changed) = unsafe {
        match target {
            // Re-assert topmost on every check: another topmost
            // window appearing later would otherwise cover the
            // overlay for the rest of the session.
            Target::Monitor(_) => (HWND_TOPMOST, true),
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
            // No WS_EX_LAYERED: layered windows are composed by DWM and
            // disqualify independent flip / hardware planes on many
            // driver+Windows combinations, which costs a whole refresh.
            // Click-through comes from WS_EX_TRANSPARENT + WM_NCHITTEST.
            #[cfg(test)]
            let layered = if std::env::var("FLYHIGHSCALING_TEST_LAYERED").as_deref() == Ok("1") {
                WS_EX_LAYERED
            } else {
                WINDOW_EX_STYLE(0)
            };
            #[cfg(not(test))]
            let layered = WINDOW_EX_STYLE(0);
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
            // HTTRANSPARENT: clicks fall through to the game. Only the
            // overlay is click-through (WS_EX_TRANSPARENT); the preview
            // window must stay draggable and closable.
            WM_NCHITTEST
                if GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 =>
            {
                LRESULT(-1)
            }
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
