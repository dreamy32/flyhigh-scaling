use super::GpuFrame;
use anyhow::{Context, Result, ensure};
use std::mem::ManuallyDrop;
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D11::*,
            Direct3D12::*,
            Dxgi::{
                Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
                DXGI_SHARED_RESOURCE_READ, IDXGIDevice, IDXGIResource1,
            },
        },
        System::Threading::{CreateEventW, WaitForSingleObject},
    },
    core::{Interface, Owned, PCWSTR},
};

const SAMPLED_ROWS: u32 = 36;
const LARGEST_READ: u32 = 2560 * 1440;
const PATIENCE_MS: u32 = 1000;
const OPENED: usize = 4;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Seen {
    New,
    Same,
    Unsure,
}

struct Readback {
    buffer: ID3D12Resource,
    bytes: *const u8,
    len: usize,
}

impl Readback {
    fn new(device: &ID3D12Device, len: usize) -> Result<Self> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: len as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        unsafe {
            let mut buffer: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )?;
            let buffer = buffer.context("No copy readback")?;
            let mut bytes = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut bytes))?;
            ensure!(!bytes.is_null(), "No copy readback memory");
            Ok(Self {
                buffer,
                bytes: bytes.cast(),
                len,
            })
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bytes, self.len) }
    }
}

struct Sized {
    size: (u32, u32),
    rows: Readback,
    whole: Option<[Readback; 2]>,
}

struct Batch {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
}

pub(super) struct CopyQueue {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    batches: [Batch; 2],
    fence: ID3D12Fence,
    done: Owned<HANDLE>,
    submitted: u64,
    sources: Vec<(ID3D11Texture2D, ID3D12Resource)>,
    sized: Option<Sized>,
    last_rows: Vec<u8>,
}

unsafe impl Send for CopyQueue {}

impl Drop for CopyQueue {
    fn drop(&mut self) {
        let _ = self.wait();
    }
}

fn pitch(width: u32) -> u32 {
    (width * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT)
}

fn slice(width: u32) -> u32 {
    pitch(width).next_multiple_of(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)
}

fn sampled(height: u32) -> impl Iterator<Item = u32> {
    let rows = SAMPLED_ROWS.min(height);
    (0..rows).map(move |row| (row * 2 + 1) * height / (rows * 2))
}

fn texture(resource: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(resource.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    }
}

fn buffer(resource: &ID3D12Resource, offset: u64, size: (u32, u32)) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: ManuallyDrop::new(Some(resource.clone())),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: offset,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: size.0,
                    Height: size.1,
                    Depth: 1,
                    RowPitch: pitch(size.0),
                },
            },
        },
    }
}

fn copy(
    list: &ID3D12GraphicsCommandList,
    mut to: D3D12_TEXTURE_COPY_LOCATION,
    mut from: D3D12_TEXTURE_COPY_LOCATION,
    (width, top, bottom): (u32, u32, u32),
) {
    let region = D3D12_BOX {
        left: 0,
        top,
        front: 0,
        right: width,
        bottom,
        back: 1,
    };
    unsafe {
        list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&region));
        ManuallyDrop::drop(&mut to.pResource);
        ManuallyDrop::drop(&mut from.pResource);
    }
}

pub(super) fn takes(source: &ID3D11Texture2D) -> bool {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { source.GetDesc(&mut desc) };
    desc.Format == DXGI_FORMAT_R8G8B8A8_UNORM
        && desc.SampleDesc.Count == 1
        && desc.MiscFlags & D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 as u32 != 0
        && desc.MiscFlags & D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32 == 0
}

impl CopyQueue {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let mut created: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut created)?;
            let device = created.context("No Direct3D 12 device")?;
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_COPY,
                ..Default::default()
            })?;
            let batch = || -> Result<Batch> {
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
                list.Close()?;
                Ok(Batch { allocator, list })
            };
            let batches = [batch()?, batch()?];
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let done = Owned::new(CreateEventW(None, false, false, None)?);
            Ok(Self {
                device,
                queue,
                batches,
                fence,
                done,
                submitted: 0,
                sources: Vec::new(),
                sized: None,
                last_rows: Vec::new(),
            })
        }
    }

    fn source(&mut self, source: &ID3D11Texture2D) -> Result<ID3D12Resource> {
        if let Some((_, opened)) = self.sources.iter().find(|(texture, _)| texture == source) {
            return Ok(opened.clone());
        }
        if self.sources.len() >= OPENED {
            self.wait()?;
            self.sources.clear();
        }
        let opened = unsafe {
            let handle = Owned::new(source.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                DXGI_SHARED_RESOURCE_READ.0,
                PCWSTR::null(),
            )?);
            self.open(*handle)?
        };
        self.sources.push((source.clone(), opened.clone()));
        Ok(opened)
    }

    fn open(&self, handle: HANDLE) -> Result<ID3D12Resource> {
        let mut opened: Option<ID3D12Resource> = None;
        unsafe { self.device.OpenSharedHandle(handle, &mut opened)? };
        opened.context("No shared picture in Direct3D 12")
    }

    fn target(&self, frame: &GpuFrame) -> Result<ID3D12Resource> {
        if let Some(opened) = frame.copied_by.get() {
            return Ok(opened.clone());
        }
        let opened = self.open(*frame.handle)?;
        Ok(frame.copied_by.get_or_init(|| opened).clone())
    }

    fn submit(
        &mut self,
        batch: usize,
        record: impl FnOnce(&ID3D12GraphicsCommandList),
    ) -> Result<()> {
        let Batch { allocator, list } = &self.batches[batch];
        unsafe {
            allocator.Reset()?;
            list.Reset(allocator, None)?;
            record(list);
            list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            self.submitted += 1;
            self.queue.Signal(&self.fence, self.submitted)?;
        }
        Ok(())
    }

    fn wait(&self) -> Result<()> {
        unsafe {
            if self.fence.GetCompletedValue() >= self.submitted {
                return Ok(());
            }
            self.fence
                .SetEventOnCompletion(self.submitted, *self.done)?;
            while self.fence.GetCompletedValue() < self.submitted {
                ensure!(
                    WaitForSingleObject(*self.done, PATIENCE_MS) == WAIT_OBJECT_0,
                    "The copy queue does not answer"
                );
            }
            self.device.GetDeviceRemovedReason()?;
        }
        Ok(())
    }

    fn fit(&mut self, size: (u32, u32)) -> Result<()> {
        if self.sized.as_ref().is_some_and(|sized| sized.size == size) {
            return Ok(());
        }
        self.wait()?;
        self.sized = None;
        self.last_rows.clear();
        let rows = sampled(size.1).count();
        let whole = if size.0 * size.1 <= LARGEST_READ {
            let len = pitch(size.0) as usize * size.1 as usize;
            Some([
                Readback::new(&self.device, len)?,
                Readback::new(&self.device, len)?,
            ])
        } else {
            None
        };
        self.sized = Some(Sized {
            size,
            rows: Readback::new(&self.device, slice(size.0) as usize * rows)?,
            whole,
        });
        Ok(())
    }

    pub(super) fn look(
        &mut self,
        source: &ID3D11Texture2D,
        size: (u32, u32),
        frame: Option<&GpuFrame>,
        previous: Option<&GpuFrame>,
    ) -> Result<Seen> {
        self.fit(size)?;
        self.wait()?;
        let source = self.source(source)?;
        let target = frame.map(|frame| self.target(frame)).transpose()?;
        let rows = self.sized.as_ref().unwrap().rows.buffer.clone();
        let (width, height) = size;
        self.submit(0, |list| {
            for (index, row) in sampled(height).enumerate() {
                let offset = index as u64 * u64::from(slice(width));
                let to = buffer(&rows, offset, (width, 1));
                copy(list, to, texture(&source), (width, row, row + 1));
            }
            if let Some(target) = &target {
                copy(list, texture(target), texture(&source), (width, 0, height));
            }
        })?;
        self.wait()?;
        let sized = self.sized.as_ref().unwrap();
        let known = previous.is_some() && !self.last_rows.is_empty();
        if !known || sized.rows.bytes() != self.last_rows {
            return Ok(Seen::New);
        }
        let Some([_, now]) = &sized.whole else {
            return Ok(Seen::Unsure);
        };
        let now = now.buffer.clone();
        self.submit(0, |list| {
            let to = buffer(&now, 0, size);
            copy(list, to, texture(&source), (width, 0, height));
        })?;
        self.wait()?;
        let [last, now] = self.sized.as_ref().unwrap().whole.as_ref().unwrap();
        Ok(if last.bytes() == now.bytes() {
            Seen::Same
        } else {
            Seen::New
        })
    }

    pub(super) fn keep(&mut self, frame: &GpuFrame) -> Result<()> {
        let target = self.target(frame)?;
        let Some(sized) = &self.sized else {
            return Ok(());
        };
        self.last_rows.clear();
        self.last_rows.extend_from_slice(sized.rows.bytes());
        let size = sized.size;
        if let Some([last, _]) = &sized.whole {
            let last = last.buffer.clone();
            self.submit(1, |list| {
                let to = buffer(&last, 0, size);
                copy(list, to, texture(&target), (size.0, 0, size.1));
            })?;
        }
        Ok(())
    }
}
