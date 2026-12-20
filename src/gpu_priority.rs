use std::{
    collections::HashMap,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
        // Load once: every switch used to leak a module handle.
        static GDI: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
        let gdi = windows::Win32::Foundation::HMODULE(
            *GDI.get_or_init(|| LoadLibraryW(w!("gdi32.dll")).map_or(0, |module| module.0 as isize))
                as _,
        );
        if gdi.is_invalid() {
            return Err("gdi32.dll is missing".into());
        }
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
    // Start realtime: the first seconds of a session are when the GPU is
    // saturated and generation would queue behind the game. Auto demotes
    // after sustained idle (see Auto::update).
    realtime: true,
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

/// Process-wide arbitration: the D3DKMT class and the engine class
/// are per-process, but sessions are per-monitor. One session
/// ending used to drop the class to Normal under a second session
/// still running realtime. Each session registers what it wants;
/// the applied class is the maximum, Normal only when none remain.
static WANTED: Mutex<Option<HashMap<u64, Class>>> = Mutex::new(None);

/// Register `class` for `session` and run `apply` with the
/// arbitrated class while still holding the lock. Applying
/// after unlocking let a fast toggle land a stale class (say
/// Normal from a release) on top of a newer Realtime.
pub(crate) fn want<T>(session: u64, class: Class, apply: impl FnOnce(Class) -> T) -> T {
    let mut wanted = WANTED.lock().unwrap();
    let wanted = wanted.get_or_insert_with(HashMap::new);
    wanted.insert(session, class);
    apply(wanted.values().copied().max().unwrap_or(Class::Normal))
}

/// Drop `session`'s registration and run `apply` with the
/// arbitrated class under the same lock; see `want`.
pub(crate) fn release<T>(session: u64, apply: impl FnOnce(Class) -> T) -> T {
    let mut wanted = WANTED.lock().unwrap();
    let class = match wanted.as_mut() {
        Some(wanted) => {
            wanted.remove(&session);
            wanted.values().copied().max().unwrap_or(Class::Normal)
        }
        None => Class::Normal,
    };
    apply(class)
}
