use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, HANDLE, HMODULE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FENCE_FLAG_SHARED, D3D11_SDK_VERSION,
                D3D11CreateDevice, ID3D11Device, ID3D11Device5, ID3D11Fence,
            },
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Interface, Owned, PCWSTR},
};

use crate::{
    framegen::{Fence, Runtime, Stream},
    gpu_frames::GpuFrame,
    preferences::{Content, Generation},
};

pub(crate) const MAX_CAP: usize = 48;
const WAIT_MS: u32 = 1000;

/// Textures that must fit in the pool beside the pacer queue itself:
/// playback keeps `queue + 4` pictures (`pacing::kept_for`), and
/// around them sit the frame being presented (1), a warp output (1)
/// and the mids in flight while a batch is submitted (2). Queue,
/// keep and cap are all derived with this one slack, so
/// `keep + present + warp + in-flight <= cap` holds at every factor:
/// game x32 is queue 34, keep 38, cap 42 (38 + 1 + 1 + 2 = 42); game
/// x2 is queue 6, keep 10, cap 14. Video wants a queue of
/// `3 * ceiling`, but the cap is clamped to `MAX_CAP`, so the queue
/// is cut to fit under it instead of promising the pacer frames the
/// pool cannot hold: video x32 is queue 40 under cap 48 (not 96),
/// video x4 queue 24 under cap 32.
const POOL_SLACK: u32 = 8;

fn raw_queue(generation: &Generation, content: Content, refresh_hz: u32) -> u32 {
    match content {
        // Auto is unresolved only in estimates; a session resolves it to
        // Game or Video first, and most sources are games.
        Content::Game | Content::Auto => (generation.ceiling(refresh_hz) + 2).max(6),
        Content::Video | Content::Anime => (3 * generation.ceiling(refresh_hz)).max(24),
    }
}

/// How deep the pacer may queue generated frames for this content. The
/// output pool is sized from the same number, so the two cannot drift.
pub(crate) fn queue_capacity(generation: &Generation, content: Content, refresh_hz: u32) -> u32 {
    let raw = raw_queue(generation, content, refresh_hz);
    // Never promise more queue than the (clamped) pool can hold
    // beside the slack above.
    raw.min(output_cap(generation, content, refresh_hz) as u32 - POOL_SLACK)
}

/// Pool bound: the pacer queue plus the frames in flight around it
/// (see `POOL_SLACK`), clamped so x32 video cannot grow without
/// limit. Game queues are small enough that the clamp never binds
/// and the cap is exactly `queue + POOL_SLACK`.
pub(crate) fn output_cap(generation: &Generation, content: Content, refresh_hz: u32) -> usize {
    (raw_queue(generation, content, refresh_hz) + POOL_SLACK).clamp(12, MAX_CAP as u32) as usize
}

pub(crate) struct Outputs {
    size: (u32, u32),
    cap: usize,
    peak: usize,
    cap_hits: u64,
    targets: Vec<(Arc<GpuFrame>, u32)>,
    d3d: ID3D11Device,
    engine_fence: Fence,
    fence: ID3D11Fence,
    done: Owned<HANDLE>,
    waiter: Option<Arc<Waiter>>,
    warp_waiter: Option<Arc<Waiter>>,
    value: u64,
}

unsafe impl Send for Outputs {}

impl Outputs {
    pub(crate) fn new(
        runtime: &Arc<Runtime>,
        size: (u32, u32),
        capture: Option<&ID3D11Device>,
        cap: usize,
    ) -> Result<Self> {
        let d3d = match capture {
            Some(device) => device.clone(),
            None => hardware_device()?,
        };
        unsafe {
            let mut fence: Option<ID3D11Fence> = None;
            d3d.cast::<ID3D11Device5>()
                .context("Direct3D 11.4 is needed for a shared fence")?
                .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)?;
            let fence = fence.context("No fence")?;
            let shared =
                Owned::new(fence.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?);
            let engine_fence = runtime.import_d3d11_fence(shared.0 as isize)?;
            let done = Owned::new(CreateEventW(None, false, false, PCWSTR::null())?);
            Ok(Self {
                size,
                cap: cap.max(1),
                peak: 0,
                cap_hits: 0,
                targets: Vec::new(),
                d3d,
                engine_fence,
                fence,
                done,
                waiter: None,
                warp_waiter: None,
                value: 0,
            })
        }
    }

    pub(crate) fn take(&mut self, stream: &mut Stream) -> Result<Option<(u32, Arc<GpuFrame>)>> {
        if let Some((frame, slot)) = self
            .targets
            .iter()
            .find(|(frame, _)| Arc::strong_count(frame) == 1)
        {
            return Ok(Some((*slot, frame.clone())));
        }
        if self.targets.len() >= self.cap {
            self.cap_hits += 1;
            return Ok(None);
        }
        Ok(Some(self.grow(stream)?))
    }

    fn grow(&mut self, stream: &mut Stream) -> Result<(u32, Arc<GpuFrame>)> {
        let frame = Arc::new(GpuFrame::new(&self.d3d, self.size)?);
        let slot = stream.import_output(frame.handle())?;
        self.targets.push((frame.clone(), slot));
        self.peak = self.peak.max(self.targets.len());
        Ok((slot, frame))
    }

    /// Allocate up to `n` textures ahead of the hot path. Partial
    /// success is usable: returns how many the pool holds afterwards
    /// and the error that stopped it, if any.
    pub(crate) fn preallocate(
        &mut self,
        stream: &mut Stream,
        n: usize,
    ) -> (usize, Option<anyhow::Error>) {
        let n = n.min(self.cap);
        let mut error = None;
        while self.targets.len() < n {
            if let Err(failed) = self.grow(stream) {
                error = Some(failed);
                break;
            }
        }
        (self.targets.len(), error)
    }

    /// Follow a live factor change: raising the cap lets take() grow
    /// the pool to it; lowering it only stops further growth, the
    /// textures already made stay for reuse.
    pub(crate) fn set_cap(&mut self, cap: usize) {
        self.cap = cap.max(1);
    }

    pub(crate) fn len(&self) -> usize {
        self.targets.len()
    }

    pub(crate) fn cap(&self) -> usize {
        self.cap
    }

    pub(crate) fn peak(&self) -> usize {
        self.peak
    }

    pub(crate) fn cap_hits(&self) -> u64 {
        self.cap_hits
    }

    pub(crate) fn finish(&mut self) -> Result<()> {
        let mark = self.mark()?;
        self.wait(mark)
    }

    /// Signal and hand back a waiter instead of blocking: the caller can
    /// keep the GPU queue fed and collect the cost when the fence lands.
    pub(crate) fn finish_async(&mut self) -> Result<(Arc<Waiter>, u64)> {
        let mark = self.mark()?;
        Ok((cached_waiter(&mut self.waiter, &self.fence)?, mark))
    }

    /// Like `finish_async`, but on the warp thread's own waiter: the
    /// pair-cost collector may be waiting on the shared one at the same
    /// time, and two waits on one auto-reset event would wake only one
    /// of them. Warp runs on the present thread alone, so its waiter is
    /// never waited on concurrently either.
    pub(crate) fn finish_warp(&mut self) -> Result<(Arc<Waiter>, u64)> {
        let mark = self.mark()?;
        Ok((cached_waiter(&mut self.warp_waiter, &self.fence)?, mark))
    }

    pub(crate) fn mark(&mut self) -> Result<u64> {
        self.value += 1;
        self.engine_fence.signal(self.value)?;
        Ok(self.value)
    }

    pub(crate) fn wait(&self, mark: u64) -> Result<()> {
        wait(&self.fence, &self.done, mark, WAIT_MS).map(|_| ())
    }

    pub(crate) fn waiter(&self) -> Result<Waiter> {
        Ok(Waiter {
            fence: self.fence.clone(),
            done: unsafe { Owned::new(CreateEventW(None, false, false, PCWSTR::null())?) },
        })
    }
}

pub(crate) struct Waiter {
    fence: ID3D11Fence,
    done: Owned<HANDLE>,
}

unsafe impl Send for Waiter {}

// The pair-cost collector waits on the shared waiter from its own thread
// while Outputs keeps the other Arc. wait() only touches the fence and
// the event handle, both usable from any thread; callers must still not
// wait on the same waiter concurrently, as the shared auto-reset event
// would wake only one of them.
unsafe impl Sync for Waiter {}

impl Waiter {
    pub(crate) fn wait(&self, mark: u64) -> Result<()> {
        wait(&self.fence, &self.done, mark, WAIT_MS).map(|_| ())
    }

    /// Bounded wait: `Ok(false)` on timeout, for callers on a
    /// deadline that would rather skip than stall (warp).
    pub(crate) fn wait_for(&self, mark: u64, limit: Duration) -> Result<bool> {
        wait(
            &self.fence,
            &self.done,
            mark,
            limit.as_millis().clamp(1, u128::from(WAIT_MS)) as u32,
        )
    }
}

fn cached_waiter(slot: &mut Option<Arc<Waiter>>, fence: &ID3D11Fence) -> Result<Arc<Waiter>> {
    if slot.is_none() {
        *slot = Some(Arc::new(Waiter {
            fence: fence.clone(),
            done: unsafe { Owned::new(CreateEventW(None, false, false, PCWSTR::null())?) },
        }));
    }
    Ok(slot.clone().unwrap())
}

fn wait(fence: &ID3D11Fence, done: &Owned<HANDLE>, mark: u64, limit_ms: u32) -> Result<bool> {
    unsafe {
        if fence.GetCompletedValue() >= mark {
            return Ok(true);
        }
        fence.SetEventOnCompletion(mark, **done)?;
        if WaitForSingleObject(**done, limit_ms) != WAIT_OBJECT_0 {
            if limit_ms >= WAIT_MS {
                bail!("Waiting for a generated frame");
            }
            return Ok(false);
        }
    }
    Ok(true)
}

fn hardware_device() -> Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.context("No Direct3D 11 device")
}

#[cfg(test)]
mod tests;
