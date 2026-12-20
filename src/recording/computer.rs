use serde_json::{Value, json};
use windows::{
    Win32::{
        Foundation::{FILETIME, HWND},
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1},
        System::{
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD,
                RRF_RT_REG_SZ, RegGetValueW,
            },
            SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes},
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
    core::{HSTRING, Interface},
};

use crate::capture::{self, Target};

pub(super) fn local_time() -> String {
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

pub(super) fn application(target: Target) -> String {
    let Target::Window(raw) = target else {
        return "display".into();
    };
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(HWND(raw as _), Some(&mut process)) };
    capture::application_path(process)
        .map_or_else(|| "window".into(), |path| capture::exe_name(&path))
}

pub(super) fn in_front(target: Target) -> bool {
    match target {
        Target::Window(raw) => unsafe { GetForegroundWindow() }.0 as isize == raw,
        Target::Monitor(_) => true,
    }
}

pub(super) fn source(target: Target, application: String) -> Value {
    let bounds = target.bounds().unwrap_or_default();
    json!({
        "application": application,
        "size": [bounds.right - bounds.left, bounds.bottom - bounds.top],
        "fills_monitor": target.fills_monitor(),
        "monitor_hz": target.refresh_hz(),
    })
}

pub(super) fn facts() -> Value {
    const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const CPU: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    const DRIVERS: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
    const DWM: &str = r"SOFTWARE\Microsoft\Windows\Dwm";
    const DIRECTX: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
    const GAME_BAR: &str = r"Software\Microsoft\GameBar";
    let machine = |key, value| text(HKEY_LOCAL_MACHINE, key, value);
    let monitors: Vec<Value> = capture::monitors()
        .unwrap_or_default()
        .iter()
        .map(|monitor| json!({"label": monitor.label, "hz": monitor.target.refresh_hz()}))
        .collect();
    let mut power = SYSTEM_POWER_STATUS::default();
    let on_battery = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.ACLineStatus == 0;
    json!({
        "windows": format!(
            "{} {}.{}",
            machine(VERSION, "DisplayVersion").unwrap_or_default(),
            machine(VERSION, "CurrentBuildNumber").unwrap_or_default(),
            number(HKEY_LOCAL_MACHINE, VERSION, "UBR").unwrap_or_default(),
        ),
        "cpu": machine(CPU, "ProcessorNameString").map(|name| name.trim().to_owned()),
        "threads": std::thread::available_parallelism().map_or(0, usize::from),
        "ram_mb": memory().ullTotalPhys >> 20,
        "gpus": gpus(),
        "monitors": monitors,
        "on_battery": on_battery,
        "gpu_scheduling": number(HKEY_LOCAL_MACHINE, DRIVERS, "HwSchMode"),
        "overlay_test_mode": number(HKEY_LOCAL_MACHINE, DWM, "OverlayTestMode"),
        "directx": text(HKEY_CURRENT_USER, DIRECTX, "DirectXUserGlobalSettings"),
        "game_mode": number(HKEY_CURRENT_USER, GAME_BAR, "AutoGameModeEnabled"),
    })
}

fn gpus() -> Vec<Value> {
    let mut gpus = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return gpus;
    };
    for index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.map(|version| {
            [version >> 48, version >> 32, version >> 16, version]
                .map(|part| (part & 0xffff).to_string())
                .join(".")
        });
        gpus.push(json!({
            "name": String::from_utf16_lossy(&desc.Description).trim_end_matches('\0'),
            "id": format!("{:04x}:{:04x}", desc.VendorId, desc.DeviceId),
            "luid": crate::adapters::format_luid(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
            "memory_mb": desc.DedicatedVideoMemory >> 20,
            "driver": driver.ok(),
        }));
    }
    gpus
}

fn text(root: HKEY, key: &str, value: &str) -> Option<String> {
    let mut buffer = [0_u16; 512];
    let bytes = read(root, key, value, RRF_RT_REG_SZ, &mut buffer)?;
    let units = &buffer[..(bytes as usize / 2).min(buffer.len())];
    Some(
        String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_owned(),
    )
}

fn number(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let mut number = [0_u32];
    read(root, key, value, RRF_RT_REG_DWORD, &mut number)?;
    Some(number[0])
}

fn read<T>(
    root: HKEY,
    key: &str,
    value: &str,
    kind: REG_ROUTINE_FLAGS,
    into: &mut [T],
) -> Option<u32> {
    let mut bytes = size_of_val(into) as u32;
    unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(key),
            &HSTRING::from(value),
            kind,
            None,
            Some(into.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .is_ok()
    .then_some(bytes)
}

fn memory() -> MEMORYSTATUSEX {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GlobalMemoryStatusEx(&mut status) };
    status
}

pub(super) fn free_memory() -> u64 {
    memory().ullAvailPhys
}

pub(super) struct Cpu {
    own: u64,
    busy: u64,
    total: u64,
}

impl Cpu {
    pub(super) fn start() -> Self {
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        let [mut made, mut ended, mut own_kernel, mut own_user] = [FILETIME::default(); 4];
        unsafe {
            let _ = GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user));
            let _ = GetProcessTimes(
                GetCurrentProcess(),
                &mut made,
                &mut ended,
                &mut own_kernel,
                &mut own_user,
            );
        }
        let total = ticks(kernel) + ticks(user);
        Self {
            own: ticks(own_kernel) + ticks(own_user),
            busy: total.saturating_sub(ticks(idle)),
            total,
        }
    }

    pub(super) fn load(&mut self) -> (f32, f32) {
        let before = std::mem::replace(self, Self::start());
        let all = self.total.saturating_sub(before.total).max(1) as f32;
        (
            self.own.saturating_sub(before.own) as f32 / all,
            self.busy.saturating_sub(before.busy) as f32 / all,
        )
    }
}
