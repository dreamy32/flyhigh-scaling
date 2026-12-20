use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{LIM_SMALL, LoadIconMetric},
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, GetCursorPos,
                GetForegroundWindow, GetWindowRect, HICON, HWND_TOPMOST, IsIconic, IsWindowVisible,
                PostMessageW, RegisterClassW, RegisterWindowMessageW, SW_HIDE, SW_MINIMIZE,
                SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
                ShowWindow, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP,
                WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

static PANEL: AtomicIsize = AtomicIsize::new(0);
static MENU: AtomicIsize = AtomicIsize::new(0);
static ICON: AtomicIsize = AtomicIsize::new(0);
static ICON_RUNNING: AtomicIsize = AtomicIsize::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);
static EXITING: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static WINDOW: AtomicIsize = AtomicIsize::new(0);

const CALLBACK: u32 = WM_APP + 1;
// The shell's keyboard activation of the icon (Enter/Space on the
// focused icon); the windows crate has no constant for it.
const NIN_KEYSELECT: u32 = 1025;
const MENU_GAP: f32 = 12.;

pub(crate) struct Tray {
    window: HWND,
}

impl Tray {
    pub(crate) fn new(panel: HWND) -> Option<Self> {
        PANEL.store(panel.0 as isize, Ordering::Relaxed);
        unsafe {
            let instance = GetModuleHandleW(None).ok()?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: w!("FlyHighScaling.Tray"),
                ..Default::default()
            };
            RegisterClassW(&class);
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(w!("TaskbarCreated")),
                Ordering::Relaxed,
            );
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("FlyHighScaling.Tray"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .ok()?;
            WINDOW.store(window.0 as isize, Ordering::Relaxed);
            for (id, slot) in [(1, &ICON), (2, &ICON_RUNNING)] {
                if let Ok(icon) = LoadIconMetric(Some(instance), PCWSTR(id as _), LIM_SMALL) {
                    slot.store(icon.0 as isize, Ordering::Relaxed);
                }
            }
            let tray = Self { window };
            add(window).then_some(tray)
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data(self.window));
            let _ = DestroyWindow(self.window);
            WINDOW.store(0, Ordering::Relaxed);
            for slot in [&ICON, &ICON_RUNNING] {
                let icon = slot.swap(0, Ordering::Relaxed);
                if icon != 0 {
                    let _ = DestroyIcon(HICON(icon as _));
                }
            }
        }
    }
}

pub(crate) fn exiting() -> bool {
    EXITING.load(Ordering::Relaxed)
}

pub(crate) fn exit() {
    EXITING.store(true, Ordering::Relaxed);
    unsafe {
        let _ = PostMessageW(Some(panel()), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

pub(crate) fn hide() {
    unsafe {
        let _ = ShowWindow(panel(), SW_HIDE);
    }
}

pub(crate) fn shown() -> bool {
    let panel = panel();
    unsafe { IsWindowVisible(panel).as_bool() && !IsIconic(panel).as_bool() }
}

pub(crate) fn show() {
    let panel = panel();
    unsafe {
        let _ = ShowWindow(
            panel,
            if IsIconic(panel).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = SetForegroundWindow(panel);
    }
}

pub(crate) fn toggle(to_tray: bool) {
    let panel = panel();
    unsafe {
        let in_front = IsWindowVisible(panel).as_bool()
            && !IsIconic(panel).as_bool()
            && GetForegroundWindow() == panel;
        if !in_front {
            show();
        } else if to_tray {
            hide();
        } else {
            let _ = ShowWindow(panel, SW_MINIMIZE);
        }
    }
}

pub(crate) fn set_menu(menu: HWND) {
    MENU.store(menu.0 as isize, Ordering::Relaxed);
}

pub(crate) fn hide_menu() {
    unsafe {
        let _ = ShowWindow(menu_window(), SW_HIDE);
    }
}

pub(crate) fn set_running(running: bool) {
    if RUNNING.swap(running, Ordering::Relaxed) == running {
        return;
    }
    let window = HWND(WINDOW.load(Ordering::Relaxed) as _);
    if window.is_invalid() {
        return;
    }
    let data = described(window);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn panel() -> HWND {
    HWND(PANEL.load(Ordering::Relaxed) as _)
}

fn menu_window() -> HWND {
    HWND(MENU.load(Ordering::Relaxed) as _)
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

fn described(window: HWND) -> NOTIFYICONDATAW {
    let running = RUNNING.load(Ordering::Relaxed);
    let mut data = data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = CALLBACK;
    let icon = if running { &ICON_RUNNING } else { &ICON };
    data.hIcon = HICON(icon.load(Ordering::Relaxed) as _);
    let tip = if running {
        "FlyHighScaling: running"
    } else {
        "FlyHighScaling"
    };
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    data
}

fn add(window: HWND) -> bool {
    unsafe { Shell_NotifyIconW(NIM_ADD, &described(window)).as_bool() }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => show(),
                // Right click, and the keyboard's two ways in: Enter or
                // Space on the focused icon, and Shift+F10 / the menu
                // key. Both open the same menu, which is keyboard
                // navigable once open.
                WM_RBUTTONUP | WM_CONTEXTMENU | NIN_KEYSELECT => open_menu(),
                _ => {}
            }
            LRESULT(0)
        }
        message if message != 0 && message == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            add(window);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn open_menu() {
    let menu = menu_window();
    if menu.is_invalid() {
        return;
    }
    unsafe {
        if IsWindowVisible(menu).as_bool() {
            let _ = ShowWindow(menu, SW_HIDE);
            return;
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let (mut dpi, mut unused) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
        let gap = (MENU_GAP * dpi as f32 / 96.).round() as i32;
        let (mut outer, mut visible) = (RECT::default(), RECT::default());
        if GetWindowRect(menu, &mut outer).is_err() {
            return;
        }
        if DwmGetWindowAttribute(
            menu,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
            || visible.right <= visible.left
        {
            visible = outer;
        }
        let (width, height) = (visible.right - visible.left, visible.bottom - visible.top);
        let (mut right, mut bottom) = (at.x, at.y);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let work = info.rcWork;
            right = right.min(work.right - gap).max(work.left + gap + width);
            bottom = bottom.min(work.bottom - gap).max(work.top + gap + height);
        }
        let left = right - width - (visible.left - outer.left);
        let top = bottom - height - (visible.top - outer.top);
        let _ = SetWindowPos(
            menu,
            Some(HWND_TOPMOST),
            left,
            top,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let _ = ShowWindow(menu, SW_SHOW);
        let _ = SetForegroundWindow(menu);
    }
}
