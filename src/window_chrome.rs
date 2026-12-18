use anyhow::Result;
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::WindowsAndMessaging::{GetCursorPos, PostMessageW, WM_MOUSEMOVE},
};

pub(crate) fn hwnd(window: &Window) -> Result<HWND> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("cannot access FlyHighScaling window: {error}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        anyhow::bail!("FlyHighScaling requires a Win32 window");
    };
    Ok(HWND(handle.hwnd.get() as _))
}

pub(crate) fn report_pointer(window: &Window) {
    let Ok(hwnd) = hwnd(window) else { return };
    unsafe {
        let mut at = POINT::default();
        if GetCursorPos(&mut at).is_err() || !ScreenToClient(hwnd, &mut at).as_bool() {
            return;
        }
        let position = (at.x as u16 as isize) | ((at.y as u16 as isize) << 16);
        let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), LPARAM(position));
    }
}
