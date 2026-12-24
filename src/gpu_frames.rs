mod copy_queue;

use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use crate::{source_clock::Changed, zones::ROWS};
use anyhow::{Context, Result, ensure};
use copy_queue::{CopyQueue, Seen};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, Fxc::D3DCompile},
            Direct3D11::*,
            Direct3D12::ID3D12Resource,
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC,
                },
                DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE, IDXGIResource1,
            },
        },
    },
    core::{Interface, Owned, PCWSTR, s},
};

pub(crate) struct GpuFrame {
    pub(crate) id: u64,
    pub(crate) size: (u32, u32),
    device: ID3D11Device,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    target: ID3D11UnorderedAccessView,
    handle: Owned<HANDLE>,
    copied_by: OnceLock<ID3D12Resource>,
}

pub(crate) static LIVE: AtomicU64 = AtomicU64::new(0);

impl Drop for GpuFrame {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe impl Send for GpuFrame {}
unsafe impl Sync for GpuFrame {}

impl GpuFrame {
    pub(crate) fn new(device: &ID3D11Device, size: (u32, u32)) -> Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0)
                as u32,
        };
        unsafe {
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture: ID3D11Texture2D = texture.context("No shared texture")?;
            let mut view = None;
            device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
            let mut target = None;
            device.CreateUnorderedAccessView(&texture, None, Some(&mut target))?;
            let handle = texture.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
                PCWSTR::null(),
            )?;
            LIVE.fetch_add(1, Ordering::Relaxed);
            Ok(Self {
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                size,
                device: device.clone(),
                texture,
                view: view.context("No shared texture view")?,
                target: target.context("No shared texture target")?,
                handle: Owned::new(handle),
                copied_by: OnceLock::new(),
            })
        }
    }

    pub(crate) fn handle(&self) -> isize {
        self.handle.0 as isize
    }

    pub(crate) fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub(crate) fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    fn on(&self, device: &ID3D11Device) -> bool {
        self.device.as_raw() == device.as_raw()
    }

    pub(crate) fn open(&self, device: &ID3D11Device1) -> Result<ID3D11Texture2D> {
        unsafe {
            device
                .OpenSharedResource1(*self.handle)
                .context("Opening a captured frame")
        }
    }

    pub(crate) fn read(&self) -> Result<Arc<[u8]>> {
        // Only a capture's device has its immediate context guarded for several threads.
        static READING: Mutex<()> = Mutex::new(());
        let _reading = READING.lock().unwrap();
        let (width, height) = self.size;
        unsafe {
            let device = &self.device;
            let context = device.GetImmediateContext()?;
            let source = &self.texture;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                BindFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            let mut staging = None;
            device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            let staging = staging.context("No readback texture")?;
            context.CopyResource(&staging, source);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let stride = width as usize * 4;
            let mut pixels = vec![0_u8; stride * height as usize];
            for (row, output) in pixels.chunks_exact_mut(stride).enumerate() {
                let input = mapped
                    .pData
                    .cast::<u8>()
                    .add(row * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(input, output.as_mut_ptr(), stride);
            }
            context.Unmap(&staging, 0);
            Ok(pixels.into())
        }
    }
}

/// What the changes of a capture make of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Counts {
    Frame,
    /// Not a frame of its own: its changes come with the next one.
    Aside,
    /// The same, but the next capture is compared with this one.
    Seen,
}

pub(crate) enum Accepted {
    New(Arc<GpuFrame>),
    Repeat,
    Aside,
    /// No frame, but what the source shows now.
    Seen(Arc<GpuFrame>),
    Busy,
    Waiting,
}

#[derive(Default)]
pub(crate) struct FramePool {
    frames: Mutex<Vec<Arc<GpuFrame>>>,
    wanted: Mutex<Option<Wanted>>,
    asked: AtomicBool,
}

pub(crate) struct Wanted {
    pub(crate) device: ID3D11Device,
    pub(crate) size: (u32, u32),
    pub(crate) more: bool,
}

unsafe impl Send for Wanted {}

impl FramePool {
    fn take(&self, device: &ID3D11Device, size: (u32, u32)) -> Result<Arc<GpuFrame>, Accepted> {
        let frames = self.frames.lock().unwrap();
        let mut matching = frames
            .iter()
            .filter(|frame| frame.size == size && frame.on(device));
        if let Some(frame) = matching.clone().find(|frame| Arc::strong_count(frame) == 1) {
            return Ok(frame.clone());
        }
        let more = matching.next().is_some();
        drop(frames);
        *self.wanted.lock().unwrap() = Some(Wanted {
            device: device.clone(),
            size,
            more,
        });
        self.asked.store(true, Ordering::Release);
        Err(if more {
            Accepted::Busy
        } else {
            Accepted::Waiting
        })
    }

    pub(crate) fn asked(&self) -> bool {
        self.asked.load(Ordering::Acquire)
    }

    pub(crate) fn wanted(&self) -> Option<Wanted> {
        self.asked.store(false, Ordering::Release);
        self.wanted.lock().unwrap().take()
    }

    pub(crate) fn keep_only(&self, device: &ID3D11Device, size: (u32, u32)) -> usize {
        let mut frames = self.frames.lock().unwrap();
        frames.retain(|frame| frame.size == size && frame.on(device));
        frames.len()
    }

    pub(crate) fn clear(&self) {
        self.frames.lock().unwrap().clear();
    }

    pub(crate) fn add(&self, frame: Arc<GpuFrame>) {
        self.frames.lock().unwrap().push(frame);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.frames.lock().unwrap().len()
    }
}

pub(crate) struct Frames {
    device: ID3D11Device,
    view: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    input: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, (u32, u32))>,
    previous: Option<Arc<GpuFrame>>,
    shader: ID3D11ComputeShader,
    checker: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    flag: ID3D11Buffer,
    flag_view: ID3D11UnorderedAccessView,
    flag_read: ID3D11Buffer,
    copies: Copies,
}

enum Copies {
    Untried,
    On(CopyQueue),
    Off,
}

impl Frames {
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        let bytecode = compare_shader(true)?;
        let check = compare_shader(false)?;
        unsafe {
            let _ = device
                .GetImmediateContext()?
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            let mut shader = None;
            device.CreateComputeShader(bytecode, None, Some(&mut shader))?;
            let mut checker = None;
            device.CreateComputeShader(check, None, Some(&mut checker))?;
            let flag_desc = D3D11_BUFFER_DESC {
                ByteWidth: 4 * ROWS as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
                StructureByteStride: 0,
            };
            let mut flag = None;
            device.CreateBuffer(&flag_desc, None, Some(&mut flag))?;
            let flag: ID3D11Buffer = flag.context("No comparison buffer")?;
            let view_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: ROWS as u32,
                        Flags: D3D11_BUFFER_UAV_FLAG_RAW.0 as u32,
                    },
                },
            };
            let mut flag_view = None;
            device.CreateUnorderedAccessView(&flag, Some(&view_desc), Some(&mut flag_view))?;
            let read_desc = D3D11_BUFFER_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..flag_desc
            };
            let mut flag_read = None;
            device.CreateBuffer(&read_desc, None, Some(&mut flag_read))?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            Ok(Self {
                device: device.clone(),
                view: None,
                input: None,
                previous: None,
                shader: shader.context("No comparison shader")?,
                checker: checker.context("No comparison shader")?,
                sampler: sampler.context("No capture sampler")?,
                flag,
                flag_view: flag_view.context("No comparison view")?,
                flag_read: flag_read.context("No comparison readback")?,
                copies: Copies::Untried,
            })
        }
    }

    fn input(
        &mut self,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        size: (u32, u32),
    ) -> Result<ID3D11ShaderResourceView> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            ensure!(
                matches!(
                    desc.Format,
                    DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM
                ) && desc.SampleDesc.Count == 1,
                "Unsupported capture format {:?}",
                desc.Format
            );
            if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
                if let Some((texture, view)) = &self.view
                    && texture.as_raw() == source.as_raw()
                {
                    return Ok(view.clone());
                }
                let mut view = None;
                self.device
                    .CreateShaderResourceView(source, None, Some(&mut view))?;
                let view = view.context("No capture view")?;
                self.view = Some((source.clone(), view.clone()));
                return Ok(view);
            }
            if self.input.as_ref().is_none_or(|input| input.2 != size) {
                crate::diagnostics::event(
                    "info",
                    "capture.input_copy",
                    None,
                    format!(
                        "capture's texture cannot be sampled: copied, {} × {}",
                        size.0, size.1
                    ),
                );
                let copy_desc = D3D11_TEXTURE2D_DESC {
                    Width: size.0,
                    Height: size.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                    ..desc
                };
                let mut copy = None;
                self.device
                    .CreateTexture2D(&copy_desc, None, Some(&mut copy))?;
                let copy: ID3D11Texture2D = copy.context("No capture copy")?;
                let mut view = None;
                self.device
                    .CreateShaderResourceView(&copy, None, Some(&mut view))?;
                self.input = Some((copy, view.context("No capture copy view")?, size));
            }
            let (copy, view, _) = self.input.as_ref().unwrap();
            let region = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: size.0,
                bottom: size.1,
                back: 1,
            };
            context.CopySubresourceRegion(copy, 0, 0, 0, 0, source, 0, Some(&region));
            Ok(view.clone())
        }
    }

    pub(crate) fn copy(
        &mut self,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        size: (u32, u32),
        pool: &FramePool,
    ) -> Result<Option<Accepted>> {
        if matches!(self.copies, Copies::Off) || !copy_queue::takes(source) {
            return Ok(None);
        }
        if matches!(self.copies, Copies::Untried) {
            self.copies = match CopyQueue::new(&self.device) {
                Ok(queue) => Copies::On(queue),
                Err(error) => {
                    copies_off(&error);
                    Copies::Off
                }
            };
        }
        let Copies::On(queue) = &mut self.copies else {
            return Ok(None);
        };
        if (self.previous.as_ref()).is_some_and(|previous| previous.size != size) {
            self.previous = None;
        }
        let frame = match pool.take(&self.device, size) {
            Ok(frame) => Ok(frame),
            Err(Accepted::Busy) => Err(Accepted::Busy),
            Err(accepted) => return Ok(Some(accepted)),
        };
        let looked = queue.look(
            source,
            size,
            frame.as_deref().ok(),
            self.previous.as_deref(),
        );
        let new = match looked {
            Ok(Seen::New) => true,
            Ok(Seen::Same) => false,
            Ok(Seen::Unsure) => self.changed(context, source, size, size)? != [0; ROWS],
            Err(error) => {
                copies_off(&error);
                self.copies = Copies::Off;
                return Ok(None);
            }
        };
        if !new {
            return Ok(Some(Accepted::Repeat));
        }
        let frame = match frame {
            Ok(frame) => frame,
            Err(busy) => return Ok(Some(busy)),
        };
        if let Copies::On(queue) = &mut self.copies
            && let Err(error) = queue.keep(&frame)
        {
            copies_off(&error);
            self.copies = Copies::Off;
        }
        self.previous = Some(frame.clone());
        Ok(Some(Accepted::New(frame)))
    }

    fn changed(
        &mut self,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
    ) -> Result<Changed> {
        let Some(previous) = self.previous.as_ref().map(|previous| previous.view.clone()) else {
            return Ok([u32::MAX; ROWS]);
        };
        let input = self.input(context, source, source_size)?;
        unsafe {
            context.ClearUnorderedAccessViewUint(&self.flag_view, &[0; 4]);
            context.CSSetShader(&self.checker, None);
            context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(input), Some(previous)]));
            context.CSSetUnorderedAccessViews(
                1,
                1,
                Some([Some(self.flag_view.clone())].as_ptr()),
                None,
            );
            context.Dispatch(size.0.div_ceil(16), size.1.div_ceil(16), 1);
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(1, 1, Some([None].as_ptr()), None);
            context.CSSetShader(None, None);
            context.CopyResource(&self.flag_read, &self.flag);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.flag_read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let changed = *mapped.pData.cast::<Changed>();
            context.Unmap(&self.flag_read, 0);
            Ok(changed)
        }
    }

    pub(crate) fn accept(
        &mut self,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
        pool: &FramePool,
        counts: &mut dyn FnMut(&Changed) -> Counts,
    ) -> Result<Accepted> {
        if self
            .previous
            .as_ref()
            .is_some_and(|previous| previous.size != size)
        {
            self.previous = None;
        }
        let frame = match pool.take(&self.device, size) {
            Ok(frame) => frame,
            Err(Accepted::Busy) => {
                let changed = self.changed(context, source, source_size, size)?;
                return Ok(if changed == [0; ROWS] {
                    Accepted::Repeat
                } else if counts(&changed) != Counts::Frame {
                    Accepted::Aside
                } else {
                    Accepted::Busy
                });
            }
            Err(accepted) => return Ok(accepted),
        };
        let input = self.input(context, source, source_size)?;
        let previous = self.previous.as_ref().map(|previous| previous.view.clone());
        unsafe {
            context.ClearUnorderedAccessViewUint(&self.flag_view, &[0; 4]);
            context.CSSetShader(&self.shader, None);
            context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(input), previous]));
            context.CSSetUnorderedAccessViews(
                0,
                2,
                Some([Some(frame.target.clone()), Some(self.flag_view.clone())].as_ptr()),
                None,
            );
            context.Dispatch(size.0.div_ceil(16), size.1.div_ceil(16), 1);
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(0, 2, Some([None, None].as_ptr()), None);
            context.CSSetShader(None, None);
            context.CopyResource(&self.flag_read, &self.flag);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.flag_read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let changed = *mapped.pData.cast::<Changed>();
            context.Unmap(&self.flag_read, 0);
            if self.previous.is_some() {
                if changed == [0; ROWS] {
                    return Ok(Accepted::Repeat);
                }
                match counts(&changed) {
                    Counts::Frame => {}
                    Counts::Aside => return Ok(Accepted::Aside),
                    Counts::Seen => {
                        self.previous = Some(frame.clone());
                        return Ok(Accepted::Seen(frame));
                    }
                }
            }
        }
        self.previous = Some(frame.clone());
        Ok(Accepted::New(frame))
    }
}

fn copies_off(error: &anyhow::Error) {
    crate::diagnostics::event("warn", "capture.copy_queue", None, format!("{error:#}"));
}

fn compare_shader(write: bool) -> Result<&'static [u8]> {
    static SHADERS: [OnceLock<Result<Vec<u8>, String>>; 2] = [OnceLock::new(), OnceLock::new()];
    let compiled = SHADERS[usize::from(write)].get_or_init(|| {
        let source: &[u8] = if write {
            b"
            Texture2D<float4> source : register(t0);
            Texture2D<float4> previous : register(t1);
            SamplerState bilinear : register(s0);
            RWTexture2D<unorm float4> frame : register(u0);
            RWByteAddressBuffer changed : register(u1);
            groupshared uint differs;
            [numthreads(16, 16, 1)]
            void main(uint3 id : SV_DispatchThreadID, uint3 group : SV_GroupID, uint index : SV_GroupIndex) {
                uint width, height, source_width, source_height;
                frame.GetDimensions(width, height);
                source.GetDimensions(source_width, source_height);
                if (index == 0) differs = 0;
                GroupMemoryBarrierWithGroupSync();
                if (id.x < width && id.y < height) {
                float4 color;
                if (source_width == width && source_height == height) {
                    color = source[id.xy];
                } else {
                    // Smaller (the render scale): bilinear, rounded to what the frame stores so
                    // a repeat compares equal to the frame before it.
                    float2 uv = (float2(id.xy) + 0.5) / float2(width, height);
                    color = round(source.SampleLevel(bilinear, uv, 0) * 255.0) / 255.0;
                }
                frame[id.xy] = color;
                // In whole levels: a value rounded here and the same one read from the frame's
                // 8 bits may differ in the float's last bit.
                if (any(uint4(round(color * 255.0)) != uint4(round(previous[id.xy] * 255.0)))) differs = 1;
                }
                GroupMemoryBarrierWithGroupSync();
                if (index == 0 && differs != 0) {
                    uint2 cell = min((group.xy * 16 + 8) * uint2(32, 18) / uint2(width, height), uint2(31, 17));
                    changed.InterlockedOr(4 * cell.y, 1u << cell.x);
                }
            }"
        } else {
            b"
            Texture2D<float4> source : register(t0);
            Texture2D<float4> previous : register(t1);
            SamplerState bilinear : register(s0);
            RWByteAddressBuffer changed : register(u1);
            groupshared uint differs;
            [numthreads(16, 16, 1)]
            void main(uint3 id : SV_DispatchThreadID, uint3 group : SV_GroupID, uint index : SV_GroupIndex) {
                uint width, height, source_width, source_height;
                previous.GetDimensions(width, height);
                source.GetDimensions(source_width, source_height);
                if (index == 0) differs = 0;
                GroupMemoryBarrierWithGroupSync();
                if (id.x < width && id.y < height) {
                float4 color;
                if (source_width == width && source_height == height) {
                    color = source[id.xy];
                } else {
                    float2 uv = (float2(id.xy) + 0.5) / float2(width, height);
                    color = round(source.SampleLevel(bilinear, uv, 0) * 255.0) / 255.0;
                }
                // In whole levels: a value rounded here and the same one read from the frame's
                // 8 bits may differ in the float's last bit.
                if (any(uint4(round(color * 255.0)) != uint4(round(previous[id.xy] * 255.0)))) differs = 1;
                }
                GroupMemoryBarrierWithGroupSync();
                if (index == 0 && differs != 0) {
                    uint2 cell = min((group.xy * 16 + 8) * uint2(32, 18) / uint2(width, height), uint2(31, 17));
                    changed.InterlockedOr(4 * cell.y, 1u << cell.x);
                }
            }"
        };
        let mut blob = None;
        unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                None,
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                0,
                0,
                &mut blob,
                None,
            )
            .map_err(|error| error.to_string())?;
            let blob = blob.ok_or("No comparison shader bytecode")?;
            Ok(
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())
                    .to_vec(),
            )
        }
    });
    compiled
        .as_deref()
        .map_err(|error| anyhow::anyhow!("Comparison shader: {error}"))
}

pub(crate) fn swap_red_blue(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let word = u32::from_le_bytes(*pixel);
        let swapped = (word & 0xff00_ff00) | ((word >> 16) & 0xff) | ((word & 0xff) << 16);
        *pixel = swapped.to_le_bytes();
    }
}

pub(crate) fn hardware_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((
        device.context("No Direct3D 11 device")?,
        context.context("No Direct3D 11 context")?,
    ))
}

#[cfg(test)]
mod tests;
