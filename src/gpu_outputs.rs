use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{GENERIC_ALL, HANDLE, HMODULE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_FENCE_FLAG_SHARED, D3D11_SDK_VERSION,
                D3D11CreateDevice, ID3D11Device, ID3D11Device5, ID3D11Fence,
            },
        },
        System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
    },
    core::{Interface, Owned, PCWSTR},
};

use crate::{
    framegen::{Fence, Runtime, Stream},
    gpu_frames::GpuFrame,
};

const MAX_TARGETS: usize = 48;
const WAIT: Duration = Duration::from_secs(1);

pub(crate) struct Outputs {
    size: (u32, u32),
    targets: Vec<(Arc<GpuFrame>, u32)>,
    d3d: ID3D11Device,
    engine_fence: Fence,
    fence: ID3D11Fence,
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
            Ok(Self {
                size,
                targets: Vec::new(),
                d3d,
                engine_fence,
                fence,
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
        self.grow(stream).map(Some)
    }

    pub(crate) fn fill(&mut self, stream: &mut Stream, count: usize) -> Result<()> {
        while self.targets.len() < count.min(MAX_TARGETS) {
            self.grow(stream)?;
        }
        Ok(())
    }

    fn grow(&mut self, stream: &mut Stream) -> Result<(u32, Arc<GpuFrame>)> {
        let frame = Arc::new(GpuFrame::new(&self.d3d, self.size)?);
        let slot = stream.import_output(frame.handle())?;
        self.targets.push((frame.clone(), slot));
        Ok((slot, frame))
    }

    #[cfg(test)]
    pub(crate) fn finish(&mut self) -> Result<()> {
        let mark = self.mark()?;
        self.wait(mark)
    }

    pub(crate) fn mark(&mut self) -> Result<u64> {
        self.value += 1;
        self.engine_fence.signal(self.value)?;
        Ok(self.value)
    }

    #[cfg(test)]
    pub(crate) fn wait(&self, mark: u64) -> Result<()> {
        self.waiter()?.wait(mark)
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

impl Waiter {
    pub(crate) fn wait(&self, mark: u64) -> Result<()> {
        let done = wait_until(
            WAIT,
            || unsafe { self.fence.GetCompletedValue() >= mark },
            |left| unsafe {
                ResetEvent(*self.done)?;
                self.fence.SetEventOnCompletion(mark, *self.done)?;
                let ms = u32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(u32::MAX);
                match WaitForSingleObject(*self.done, ms) {
                    WAIT_OBJECT_0 | WAIT_TIMEOUT => Ok(()),
                    _ => bail!("Waiting for a generated frame"),
                }
            },
        )?;
        if !done {
            bail!("Waiting for a generated frame");
        }
        Ok(())
    }
}

// A wake proves nothing on its own: an earlier wait that timed out leaves its
// registration on the event, which fires once the fence passes that older mark.
fn wait_until(
    limit: Duration,
    mut done: impl FnMut() -> bool,
    mut sleep: impl FnMut(Duration) -> Result<()>,
) -> Result<bool> {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        sleep(left)?;
    }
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
