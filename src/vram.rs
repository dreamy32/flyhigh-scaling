use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
    UI::WindowsAndMessaging::{GetClientRect, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

use crate::capture::Target;

const MIB: f64 = 1_048_576.0;

pub(crate) fn capture_size(target: Target) -> Option<(u32, u32)> {
    let rect = match target {
        Target::Window(hwnd) => {
            let mut rect = RECT::default();
            unsafe { GetClientRect(HWND(hwnd as _), &mut rect) }.ok()?;
            rect
        }
        Target::Monitor(monitor) => {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            unsafe { GetMonitorInfoW(HMONITOR(monitor as _), &mut info) }
                .as_bool()
                .then_some(info.rcMonitor)?
        }
    };
    let size = (
        (rect.right - rect.left) as u32,
        (rect.bottom - rect.top) as u32,
    );
    (size.0 > 0 && size.1 > 0).then_some(size)
}

pub(crate) fn screen() -> (u32, u32) {
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    (width.max(1) as u32, height.max(1) as u32)
}

pub(crate) fn text(bytes: u64) -> String {
    let mib = bytes as f64 / MIB;
    if mib < 1000.0 {
        format!("{:.0} MB", (mib / 10.0).round() * 10.0)
    } else {
        let gib = format!("{:.1}", mib / 1024.0);
        format!("{} GB", gib.strip_suffix(".0").unwrap_or(&gib))
    }
}

pub(crate) fn capacity(bytes: u64) -> String {
    let gib = bytes as f64 / MIB / 1024.0;
    if gib >= 2.0 {
        format!("{:.0} GB", gib.round())
    } else {
        text(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_as_task_manager_writes_them() {
        assert_eq!(text(322 * 1_048_576), "320 MB");
        assert_eq!(text(8 * 1024 * 1_048_576), "8 GB");
        assert_eq!(text(2150 * 1_048_576), "2.1 GB");
        assert_eq!(capacity(8_384_413_696), "8 GB");
        assert_eq!(capacity(512 * 1_048_576), "510 MB");
    }
}
