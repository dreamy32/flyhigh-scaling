use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Threading::GetCurrentProcess,
        },
    },
    core::{s, w},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum Class {
    #[cfg_attr(not(test), allow(dead_code))]
    Normal = 2,
    High = 4,
    Realtime = 5,
}

pub(crate) fn set(class: Class) -> Result<(), String> {
    type SetClass = unsafe extern "system" fn(HANDLE, i32) -> i32;
    unsafe {
        let gdi = LoadLibraryW(w!("gdi32.dll")).map_err(|error| error.to_string())?;
        let function = GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass"))
            .ok_or("D3DKMTSetProcessSchedulingPriorityClass is missing")?;
        let function: SetClass = std::mem::transmute(function);
        match function(GetCurrentProcess(), class as i32) {
            0 => Ok(()),
            status => Err(format!("NTSTATUS {:#x}", status as u32)),
        }
    }
}

const BUSY: f32 = 0.5;
const IDLE: f32 = 0.3;
const TO_REALTIME: Duration = Duration::from_secs(1);
const TO_HIGH: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub(crate) struct Auto {
    realtime: bool,
    since: Option<Instant>,
}

impl Auto {
    pub(crate) fn update(&mut self, others: f32, now: Instant) -> Option<bool> {
        let (crossed, hold) = if self.realtime {
            (others < IDLE, TO_HIGH)
        } else {
            (others >= BUSY, TO_REALTIME)
        };
        if !crossed {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) < hold {
            return None;
        }
        self.realtime = !self.realtime;
        self.since = None;
        Some(self.realtime)
    }

    pub(crate) fn realtime(&self) -> bool {
        self.realtime
    }

    pub(crate) fn hold_realtime(&mut self) -> bool {
        self.since = None;
        !std::mem::replace(&mut self.realtime, true)
    }
}

pub(crate) static AUTO: Mutex<Auto> = Mutex::new(Auto {
    realtime: false,
    since: None,
});

static SLOW_GPU: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_slow_gpu(slow: bool) {
    SLOW_GPU.store(slow, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn slow_gpu() -> bool {
    SLOW_GPU.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests;
