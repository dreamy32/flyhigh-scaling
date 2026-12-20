use std::sync::Arc;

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
};

const MAX_TARGETS: usize = 48;
const WAIT_MS: u32 = 1000;

pub(crate) struct Outputs {
    size: (u32, u32),
    targets: Vec<(Arc<GpuFrame>, u32)>,
    d3d: ID3D11Device,
    engine_fence: Fence,
    fence: ID3D11Fence,
    done: Owned<HANDLE>,
    waiter: Option<Arc<Waiter>>,
    value: u64,
}

unsafe impl Send for Outputs {}

impl Outputs {
    pub(crate) fn new(
        runtime: &Arc<Runtime>,
        size: (u32, u32),
        capture: Option<&ID3D11Device>,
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
                targets: Vec::new(),
                d3d,
                engine_fence,
                fence,
                done,
                waiter: None,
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
        if self.targets.len() >= MAX_TARGETS {
            return Ok(None);
        }
        let frame = Arc::new(GpuFrame::new(&self.d3d, self.size)?);
        let slot = stream.import_output(frame.handle())?;
        self.targets.push((frame.clone(), slot));
        Ok(Some((slot, frame)))
    }

    pub(crate) fn finish(&mut self) -> Result<()> {
        let mark = self.mark()?;
        self.wait(mark)
    }

    /// Signal and hand back a waiter instead of blocking: the caller can
    /// keep the GPU queue fed and collect the cost when the fence lands.
    pub(crate) fn finish_async(&mut self) -> Result<(Arc<Waiter>, u64)> {
        let mark = self.mark()?;
        if self.waiter.is_none() {
            self.waiter = Some(Arc::new(Waiter {
                fence: self.fence.clone(),
                done: unsafe { Owned::new(CreateEventW(None, false, false, PCWSTR::null())?) },
            }));
        }
        Ok((self.waiter.clone().unwrap(), mark))
    }

    pub(crate) fn mark(&mut self) -> Result<u64> {
        self.value += 1;
        self.engine_fence.signal(self.value)?;
        Ok(self.value)
    }

    pub(crate) fn wait(&self, mark: u64) -> Result<()> {
        wait(&self.fence, &self.done, mark)
    }

    pub(crate) fn waiter(&self) -> Result<Waiter> {
        Ok(Waiter {
            fence: self.fence.clone(),
            done: unsafe { Owned::new(CreateEventW(None, false, false, PCWSTR::null())?) },
        })
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.targets.len()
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
        wait(&self.fence, &self.done, mark)
    }
}

fn wait(fence: &ID3D11Fence, done: &Owned<HANDLE>, mark: u64) -> Result<()> {
    unsafe {
        if fence.GetCompletedValue() >= mark {
            return Ok(());
        }
        fence.SetEventOnCompletion(mark, **done)?;
        if WaitForSingleObject(**done, WAIT_MS) != WAIT_OBJECT_0 {
            bail!("Waiting for a generated frame");
        }
    }
    Ok(())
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
