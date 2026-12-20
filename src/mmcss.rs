//! MMCSS registration for the hot threads.
//!
//! Registering a thread with the Multimedia Class Scheduler Service
//! under the "Games" task profile reserves it a share of the CPU and
//! keeps it from being starved by background work, which is exactly
//! what the generator, present, mouse, resolver and pair-collector
//! threads need: their wake-up latency is input lag. The capture
//! callback runs on a thread owned by Windows Capture, so it is
//! deliberately not registered here.
//!
//! Registration is best-effort: if MMCSS is unavailable the thread
//! simply runs as before, at the priority it already set for itself.

use windows::{
    Win32::{
        Foundation::HANDLE,
        System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW},
    },
    core::w,
};

/// Keeps the calling thread registered with MMCSS for as long as it
/// lives; dropping it reverts the thread to normal scheduling. Hold
/// it for the thread's whole life, next to its priority setting.
pub(crate) struct Games(HANDLE);

pub(crate) fn games() -> Option<Games> {
    let mut index = 0_u32;
    // The "Games" profile is one of the task names MMCSS ships with;
    // the index is in/out and only matters to distinguish several
    // threads registered under the same name by one process.
    unsafe { AvSetMmThreadCharacteristicsW(w!("Games"), &mut index) }
        .ok()
        .map(Games)
}

impl Drop for Games {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}
