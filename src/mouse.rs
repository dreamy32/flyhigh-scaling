use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
        },
        UI::{
            Input::{
                GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
                RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
            },
            WindowsAndMessaging::{
                CURSOR_SHOWING, CURSORINFO, CreateWindowExW, DefWindowProcW, DispatchMessageW,
                GA_ROOT, GetAncestor, GetCursorInfo, GetForegroundWindow, GetMessageW,
                HWND_MESSAGE, MSG, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_INPUT,
                WNDCLASSW,
            },
        },
    },
    core::w,
};

use crate::capture::Target;

const KEEP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Motion {
    pub at: Instant,
    pub dx: i32,
    pub dy: i32,
}

#[derive(Default)]
struct Hub {
    events: VecDeque<(u64, Motion)>,
    next: u64,
}

static HUB: Mutex<Hub> = Mutex::new(Hub {
    events: VecDeque::new(),
    next: 1,
});
static LISTENER: OnceLock<Result<(), String>> = OnceLock::new();

pub(crate) fn listen() -> Result<()> {
    LISTENER
        .get_or_init(|| {
            let (ready, started) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("mouse".into())
                .spawn(move || {
                    if let Err(error) = receive(&ready) {
                        let _ = ready.send(Err(format!("{error:#}")));
                    }
                })
                .map_err(|error| error.to_string())?;
            started
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| "the mouse thread did not start".to_string())?
        })
        .clone()
        .map_err(anyhow::Error::msg)
}

pub(crate) fn since(after: u64) -> (Vec<Motion>, u64) {
    let hub = HUB.lock().unwrap();
    // Sequences only grow, so the 3 s buffer is ordered: binary-search the
    // first unconsumed event instead of filtering the whole buffer (up to
    // thousands of events at high polling rates) on every drain.
    let (mut low, mut high) = (0, hub.events.len());
    while low < high {
        let middle = low + (high - low) / 2;
        if hub.events[middle].0 <= after {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let motion = (low..hub.events.len())
        .map(|index| hub.events[index].1)
        .collect();
    (motion, hub.next - 1)
}

#[cfg(test)]
pub(crate) static ASSUME_CAPTURED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn record(motion: Motion) {
    let mut hub = HUB.lock().unwrap();
    let sequence = hub.next;
    hub.next += 1;
    hub.events.push_back((sequence, motion));
    while hub
        .events
        .front()
        .is_some_and(|(_, old)| motion.at.saturating_duration_since(old.at) > KEEP)
    {
        hub.events.pop_front();
    }
}

fn receive(ready: &std::sync::mpsc::Sender<Result<(), String>>) -> Result<()> {
    let _mmcss = crate::mmcss::games();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: w!("FlyHighScalingMouse"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FlyHighScalingMouse"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
        .context("Mouse window")?;
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: window,
        };
        RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32)
            .context("Raw Input registration")?;
        let _ = ready.send(Ok(()));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        let at = Instant::now();
        let mut input = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lparam.0 as _),
                RID_INPUT,
                Some((&raw mut input).cast()),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read != u32::MAX && input.header.dwType == RIM_TYPEMOUSE.0 {
            let mouse = unsafe { input.data.mouse };
            let absolute = mouse.usFlags.0 & 0x01 != 0;
            if !absolute && (mouse.lLastX != 0 || mouse.lLastY != 0) {
                record(Motion {
                    at,
                    dx: mouse.lLastX,
                    dy: mouse.lLastY,
                });
            }
        }
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub(crate) fn captured(target: Target) -> bool {
    #[cfg(test)]
    if ASSUME_CAPTURED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_invalid() {
            return false;
        }
        let focused = match target {
            Target::Window(raw) => {
                GetAncestor(HWND(raw as _), GA_ROOT) == GetAncestor(foreground, GA_ROOT)
            }
            Target::Monitor(raw) => {
                MonitorFromWindow(foreground, MONITOR_DEFAULTTONULL).0 as isize == raw
            }
        };
        if !focused {
            return false;
        }
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ptScreenPos: POINT::default(),
            ..Default::default()
        };
        GetCursorInfo(&mut info).is_ok()
            && (info.flags.0 & CURSOR_SHOWING.0 == 0 || info.hCursor.is_invalid())
    }
}

#[cfg(test)]
mod tests;
