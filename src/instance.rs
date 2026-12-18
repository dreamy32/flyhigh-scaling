use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE,
            SW_SHOW, SetForegroundWindow, ShowWindow,
        },
    },
    core::{PCWSTR, w},
};

pub(crate) fn claim() -> bool {
    unsafe {
        let Ok(_mutex) = CreateMutexW(None, false, w!("Local\\FlyHighScaling.Instance")) else {
            return true;
        };
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        if let Some(window) = running_window() {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            } else if !IsWindowVisible(window).as_bool() {
                let _ = ShowWindow(window, SW_SHOW);
            }
            let _ = SetForegroundWindow(window);
        }
        false
    }
}

fn running_window() -> Option<HWND> {
    let own = std::env::current_exe()
        .ok()?
        .file_name()?
        .to_string_lossy()
        .to_lowercase();
    let mut after = None;
    while let Ok(window) =
        unsafe { FindWindowExW(None, after, PCWSTR::null(), w!("FlyHighScaling")) }
    {
        after = Some(window);
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        let same_program = crate::capture::application_path(process).is_some_and(|path| {
            std::path::Path::new(&path)
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == own)
        });
        if process != std::process::id() && same_program {
            return Some(window);
        }
    }
    None
}
