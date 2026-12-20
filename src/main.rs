#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod adapters;
mod app;
#[cfg(windows)]
mod cadence;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod crosshair;
#[cfg(windows)]
mod diagnostics;
#[cfg(windows)]
#[cfg(windows)]
mod framegen;
#[cfg(windows)]
mod gpu_cost;
#[cfg(windows)]
mod gpu_frames;
mod gpu_outputs;
#[cfg(windows)]
mod gpu_priority;
#[cfg(windows)]
mod half_rate;
#[cfg(windows)]
mod hotkeys;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod mmcss;
#[cfg(windows)]
mod mouse;
#[cfg(windows)]
mod pacing;
#[cfg(windows)]
mod preferences;
#[cfg(windows)]
mod present;
#[cfg(windows)]
mod recording;
#[cfg(windows)]
mod resources;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod source_clock;
#[cfg(all(windows, test))]
mod test_support;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod vram;
#[cfg(windows)]
#[cfg(windows)]
mod warp_dump;
#[cfg(windows)]
mod window_chrome;
#[cfg(windows)]
mod zones;

#[cfg(windows)]
fn main() {
    if !instance::claim() {
        return;
    }
    disable_power_throttling();
    quiet_vulkan_layers();
    diagnostics::init();
    ui::run();
    recording::close();
}

#[cfg(windows)]
fn quiet_vulkan_layers() {
    for variable in [
        "DISABLE_VK_LAYER_VALVE_steam_overlay_1",
        "DISABLE_VK_LAYER_VALVE_steam_fossilize_1",
        "DISABLE_VULKAN_OBS_CAPTURE",
        "EOS_OVERLAY_DISABLE_VULKAN_WIN64",
    ] {
        unsafe { std::env::set_var(variable, "1") };
    }
}

#[cfg(windows)]
fn disable_power_throttling() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        StateMask: 0,
    };
    unsafe {
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("FlyHighScaling currently requires Windows.");
    std::process::ExitCode::FAILURE
}
