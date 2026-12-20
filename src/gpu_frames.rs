use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crate::{source_clock::Changed, zones::ROWS};
use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, Fxc::D3DCompile},
            Direct3D11::*,
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC,
                },
                DXGI_ERROR_WAS_STILL_DRAWING, DXGI_SHARED_RESOURCE_READ,
                DXGI_SHARED_RESOURCE_WRITE, IDXGIResource1,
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

    /// Read the frame back through system memory. The staging texture
    /// lives on the frame's own device, so the copy stays on the
    /// adapter that holds the frame instead of crossing to whichever
    /// adapter a fresh default device would land on; the frame's own
    /// texture is the source, no shared handle needs opening. One
    /// reader is cached process-wide and the mutex is held across
    /// copy and map, so two reads never share the staging texture
    /// mid-flight.
    pub(crate) fn read(&self) -> Result<Arc<[u8]>> {
        struct Reader {
            device: ID3D11Device,
            context: ID3D11DeviceContext,
            staging: Option<((u32, u32), ID3D11Texture2D)>,
        }
        unsafe impl Send for Reader {}
        static READER: OnceLock<Mutex<Option<Reader>>> = OnceLock::new();
        let mut reader = READER.get_or_init(Mutex::default).lock().unwrap();
        if reader
            .as_ref()
            .is_none_or(|reader| !self.on(&reader.device))
        {
            let context = unsafe { self.device.GetImmediateContext()? };
            // The capture and present threads queue on this same
            // immediate context; let the runtime serialise us.
            if let Ok(multithread) = context.cast::<ID3D11Multithread>() {
                unsafe {
                    let _ = multithread.SetMultithreadProtected(true);
                }
            }
            *reader = Some(Reader {
                device: self.device.clone(),
                context,
                staging: None,
            });
        }
        let reader = reader.as_mut().unwrap();
        if reader
            .staging
            .as_ref()
            .is_none_or(|(size, _)| *size != self.size)
        {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                self.texture.GetDesc(&mut desc);
            }
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                BindFlags: 0,
                MiscFlags: 0,
                ..desc
            };
            let mut staging = None;
            unsafe {
                reader
                    .device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            }
            reader.staging = Some((self.size, staging.context("No readback texture")?));
        }
        let context = reader.context.clone();
        let staging = reader.staging.as_ref().unwrap().1.clone();
        let (width, height) = self.size;
        let stride = width as usize * 4;
        ensure!(stride > 0 && height > 0, "Empty GPU frame");
        unsafe {
            context.CopyResource(&staging, &self.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < stride {
                context.Unmap(&staging, 0);
                anyhow::bail!("Invalid readback row pitch");
            }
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

pub(crate) enum Accepted {
    New(Arc<GpuFrame>),
    Repeat,
    Aside,
    Busy,
    Waiting,
    /// Async dedup only: the dispatch is queued and the verdict will be
    /// delivered through the sink, in submission order, once the flag
    /// readback lands. The capture callback must not wait for it.
    Pending,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    New,
    Repeat,
    Aside,
}

/// The async dedup decision, pure and GPU-free.
///
/// The synchronous path compares every candidate against the last frame
/// that counted, so an aside frame's difference is naturally still
/// present in the next comparison. The async path cannot: it compares
/// against the last *submitted* frame, because the verdict for the
/// previous one may not have landed when the next dispatch is queued.
/// `aside` is the OR of the changed masks of every aside frame since
/// the last counted one, which restores the telescoping property: a
/// cell that differs from the counted frame changed in some submitted
/// step, so it is in that step's mask. The OR can also keep cells that
/// later reverted (A-B-A), so the mask handed to `counts` is a
/// superset of the true difference and the only possible error is an
/// extra `New`, never a dropped change.
#[derive(Default)]
pub(crate) struct Decider {
    aside: Changed,
}

impl Decider {
    pub(crate) fn reset(&mut self) {
        self.aside = [0; ROWS];
    }

    /// `changed` is the mask against the last submitted frame, or
    /// `None` for a frame with no reference (the first, or the first
    /// after a size change), which counts unconditionally, exactly as
    /// the synchronous path treats a missing previous frame.
    pub(crate) fn decide(
        &mut self,
        changed: Option<Changed>,
        counts: &mut dyn FnMut(&Changed) -> bool,
    ) -> Verdict {
        let Some(changed) = changed else {
            self.aside = [0; ROWS];
            return Verdict::New;
        };
        if changed == [0; ROWS] && self.aside == [0; ROWS] {
            return Verdict::Repeat;
        }
        let mut combined = self.aside;
        for (cell, step) in combined.iter_mut().zip(changed) {
            *cell |= step;
        }
        if counts(&combined) {
            self.aside = [0; ROWS];
            Verdict::New
        } else {
            self.aside = combined;
            Verdict::Aside
        }
    }
}

/// Where async verdicts go. Implemented by the capture receiver: the
/// resolver thread calls these in submission order, so `delivered`
/// sees frames exactly as the synchronous callback would have, only
/// later; `composed` is the frame's original composition time.
pub(crate) trait AsyncSink: Send + Sync {
    fn counts(&self, composed: Instant, changed: &Changed) -> bool;
    fn delivered(
        &self,
        context: &ID3D11DeviceContext,
        verdict: Verdict,
        frame: &Arc<GpuFrame>,
        composed: Instant,
    );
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

/// One comparison flag: the UAV the dispatch ORs into and the staging
/// buffer it is copied to for the CPU readback. The synchronous path
/// owns one; the async ring owns `RING` of them so a dispatch never
/// overwrites a flag that has not been read back yet.
struct FlagSlot {
    flag: ID3D11Buffer,
    view: ID3D11UnorderedAccessView,
    read: ID3D11Buffer,
}

unsafe impl Send for FlagSlot {}

fn flag_slot(device: &ID3D11Device) -> Result<FlagSlot> {
    let flag_desc = D3D11_BUFFER_DESC {
        ByteWidth: 4 * ROWS as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS.0 as u32,
        StructureByteStride: 0,
    };
    unsafe {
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
        let mut view = None;
        device.CreateUnorderedAccessView(&flag, Some(&view_desc), Some(&mut view))?;
        let read_desc = D3D11_BUFFER_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..flag_desc
        };
        let mut read = None;
        device.CreateBuffer(&read_desc, None, Some(&mut read))?;
        Ok(FlagSlot {
            flag,
            view: view.context("No comparison view")?,
            read: read.context("No comparison readback")?,
        })
    }
}

/// How many async comparisons may be in flight. Three covers a frame
/// being dispatched, one waiting on the GPU queue and one being
/// resolved; a fourth arrival stalls on the oldest, which is the
/// synchronous behaviour as the worst case, never worse.
const RING: usize = 3;

struct Pending {
    frame: Arc<GpuFrame>,
    /// The frame the dispatch compared against; held so the pool
    /// cannot recycle it while the queued dispatch still reads it.
    /// `None` forces `New` (first frame, or first after a resize).
    reference: Option<Arc<GpuFrame>>,
    slot: usize,
    composed: Instant,
    size: (u32, u32),
}

#[derive(Default)]
struct AsyncStats {
    submitted: u64,
    resolved: u64,
    stalls: u64,
    new: u64,
    repeat: u64,
    aside: u64,
}

struct AsyncInner {
    slots: Vec<FlagSlot>,
    pending: VecDeque<Pending>,
    decider: Decider,
    /// The last frame delivered as `New`; becomes `Frames::previous`
    /// if the async path is disabled and the synchronous one resumes.
    counted: Option<Arc<GpuFrame>>,
    /// The last frame dispatched, counted or not: the next dispatch
    /// compares against it.
    submitted: Option<Arc<GpuFrame>>,
    disabled: bool,
    /// One deliverer at a time owns verdict order; delivery itself
    /// happens outside this lock (see `deliver_loop`).
    delivering: bool,
    /// Frames abandoned after a failed blocking readback, held so
    /// the pool cannot recycle a texture a queued dispatch may
    /// still be writing. Released only with the whole state.
    quarantined: Vec<Arc<GpuFrame>>,
    stats: AsyncStats,
    logged_at: u64,
}

struct AsyncState {
    inner: Mutex<AsyncInner>,
    wake: Condvar,
    /// Notified when a deliverer finishes, for drain/shutdown
    /// waiters that must not overtake verdicts in flight.
    delivered: Condvar,
    stopped: AtomicBool,
    context: ID3D11DeviceContext,
    sink: Arc<dyn AsyncSink>,
}

// The immediate context is multithread-protected (set in
// `Frames::new`), so the capture callback queueing dispatches and the
// resolver thread mapping staging buffers on it are serialised by the
// runtime; everything else here is behind the mutex.
unsafe impl Send for AsyncState {}
unsafe impl Sync for AsyncState {}

pub(crate) struct Frames {
    device: ID3D11Device,
    input: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, (u32, u32))>,
    input_view: Option<(usize, ID3D11ShaderResourceView)>,
    previous: Option<Arc<GpuFrame>>,
    shader: ID3D11ComputeShader,
    sampler: ID3D11SamplerState,
    flag: ID3D11Buffer,
    flag_view: ID3D11UnorderedAccessView,
    flag_read: ID3D11Buffer,
    async_state: Option<Arc<AsyncState>>,
    async_thread: Option<JoinHandle<()>>,
    /// The async path was disabled (or shut down) and `previous` has
    /// already been restored from it; accept synchronously from now.
    async_off: bool,
}

impl Frames {
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        let bytecode = compare_shader()?;
        unsafe {
            let _ = device
                .GetImmediateContext()?
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            let mut shader = None;
            device.CreateComputeShader(bytecode, None, Some(&mut shader))?;
            let slot = flag_slot(device)?;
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
                input: None,
                input_view: None,
                previous: None,
                shader: shader.context("No comparison shader")?,
                sampler: sampler.context("No capture sampler")?,
                flag: slot.flag,
                flag_view: slot.view,
                flag_read: slot.read,
                async_state: None,
                async_thread: None,
                async_off: false,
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
                desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM && desc.SampleDesc.Count == 1,
                "Unsupported capture format {:?}",
                desc.Format
            );
            if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
                // The WGC pool reuses one texture; recreating its SRV every
                // frame is pure driver work in the capture callback.
                let key = source.as_raw() as usize;
                if let Some((known, view)) = &self.input_view
                    && *known == key
                {
                    return Ok(view.clone());
                }
                let mut view = None;
                self.device
                    .CreateShaderResourceView(source, None, Some(&mut view))?;
                let view = view.context("No capture view")?;
                self.input_view = Some((key, view.clone()));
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

    /// Queue the copy-and-compare dispatch: writes `frame`, ORs the
    /// changed cells against `previous` into `flag_view`. Shared by
    /// the synchronous and async paths so both run the identical GPU
    /// work; they differ only in when the flag is read back.
    fn dispatch(
        &self,
        context: &ID3D11DeviceContext,
        input: ID3D11ShaderResourceView,
        previous: Option<ID3D11ShaderResourceView>,
        frame: &GpuFrame,
        flag_view: &ID3D11UnorderedAccessView,
        size: (u32, u32),
    ) {
        unsafe {
            context.ClearUnorderedAccessViewUint(flag_view, &[0; 4]);
            context.CSSetShader(&self.shader, None);
            context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(input), previous]));
            context.CSSetUnorderedAccessViews(
                0,
                2,
                Some([Some(frame.target.clone()), Some(flag_view.clone())].as_ptr()),
                None,
            );
            context.Dispatch(size.0.div_ceil(16), size.1.div_ceil(16), 1);
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(0, 2, Some([None, None].as_ptr()), None);
            context.CSSetShader(None, None);
        }
    }

    /// Turn on async dedup: verdicts are delivered through `sink` by a
    /// resolver thread instead of blocking the capture callback on the
    /// flag readback. Called once, before the first `accept`; on
    /// error the caller stays on the synchronous path. The flag is
    /// read from the environment by the caller, once.
    pub(crate) fn enable_async(&mut self, sink: Arc<dyn AsyncSink>) -> Result<()> {
        if self.async_state.is_some() || self.async_off {
            return Ok(());
        }
        let mut slots = Vec::with_capacity(RING);
        for _ in 0..RING {
            slots.push(flag_slot(&self.device)?);
        }
        let context = unsafe { self.device.GetImmediateContext()? };
        let state = Arc::new(AsyncState {
            delivered: Condvar::new(),
            inner: Mutex::new(AsyncInner {
                slots,
                pending: VecDeque::new(),
                decider: Decider::default(),
                counted: None,
                submitted: None,
                disabled: false,
                delivering: false,
                quarantined: Vec::new(),
                stats: AsyncStats::default(),
                logged_at: 0,
            }),
            wake: Condvar::new(),
            stopped: AtomicBool::new(false),
            context,
            sink,
        });
        let resolver_state = state.clone();
        let thread = std::thread::Builder::new()
            .name("async-dedup".into())
            .spawn(move || resolver(&resolver_state))
            .context("Spawning the async dedup resolver")?;
        self.async_state = Some(state);
        self.async_thread = Some(thread);
        crate::diagnostics::event(
            "info",
            "capture.async_dedup",
            None,
            format!("enabled, ring of {RING} flag slots"),
        );
        Ok(())
    }

    /// Stop the resolver thread. With `deliver`, pending verdicts are
    /// drained blocking first (the GPU-fallback path, where the frames
    /// are still valid); without, they are abandoned (the session is
    /// stopping and nothing would display them). Either way the
    /// thread is joined, so it never outlives the receiver or holds
    /// the session alive through the sink.
    pub(crate) fn shutdown_async(&mut self, deliver: bool) {
        let Some(state) = self.async_state.take() else {
            return;
        };
        if deliver {
            drain(&state);
        } else {
            abandon(&state);
        }
        {
            let mut inner = state.inner.lock().unwrap();
            if deliver {
                self.previous = inner.counted.take();
            }
            log_stats(&inner, "shutdown");
            // Under the lock the resolver checks the predicate with:
            // storing outside it can lose the wakeup between its
            // check and its wait, hanging the join below.
            state.stopped.store(true, Ordering::Release);
        }
        state.wake.notify_all();
        if let Some(thread) = self.async_thread.take() {
            let _ = thread.join();
        }
        self.async_off = true;
    }

    pub(crate) fn accept(
        &mut self,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
        pool: &FramePool,
        composed: Instant,
        counts: &mut dyn FnMut(&Changed) -> bool,
    ) -> Result<Accepted> {
        if !self.async_off
            && let Some(state) = self.async_state.clone()
        {
            match self.accept_async(&state, context, source, source_size, size, pool, composed)? {
                AsyncOutcome::Done(accepted) => return Ok(accepted),
                // The async path disabled itself after a readback
                // error; resume synchronously against the last frame
                // that counted, exactly where the synchronous path
                // would have been. This frame is then classified by
                // the synchronous body below, so nothing is lost.
                AsyncOutcome::Sync(counted) => {
                    self.async_off = true;
                    self.previous = counted;
                }
            }
        }
        let _ = composed;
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
                // Do not pay a full-frame dispatch plus a blocking readback
                // to classify a frame that is about to be dropped; under
                // load that stall delays the next frame too.
                let _ = counts;
                return Ok(Accepted::Busy);
            }
            Err(accepted) => return Ok(accepted),
        };
        let input = self.input(context, source, source_size)?;
        let previous = self.previous.as_ref().map(|previous| previous.view.clone());
        self.dispatch(context, input, previous, &frame, &self.flag_view, size);
        unsafe {
            context.CopyResource(&self.flag_read, &self.flag);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.flag_read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let changed = *mapped.pData.cast::<Changed>();
            context.Unmap(&self.flag_read, 0);
            if self.previous.is_some() {
                if changed == [0; ROWS] {
                    return Ok(Accepted::Repeat);
                }
                if !counts(&changed) {
                    return Ok(Accepted::Aside);
                }
            }
        }
        self.previous = Some(frame.clone());
        Ok(Accepted::New(frame))
    }

    fn accept_async(
        &mut self,
        state: &AsyncState,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
        pool: &FramePool,
        composed: Instant,
    ) -> Result<AsyncOutcome> {
        // Whatever has landed since the last callback is delivered
        // now, in order, before this frame is even dispatched; the
        // resolver thread is the backstop for when no next callback
        // comes (a scene that just went static). Delivery runs
        // outside the inner lock, so it cannot stall a submit behind
        // the sink's session locks, nor the sink behind a submit.
        resolve_ready(state);
        // The lock is held across the submit itself: it serialises
        // slot claims against the deliverer popping pending, and the
        // work under it is queueing GPU commands, not waiting for
        // them. The deliberate stall and drain drop it and re-check.
        let mut inner = loop {
            let mut inner = state.inner.lock().unwrap();
            if inner.disabled {
                return Ok(AsyncOutcome::Sync(inner.counted.take()));
            }
            if inner
                .submitted
                .as_ref()
                .is_some_and(|submitted| submitted.size != size)
            {
                // A frame of the old size must never be delivered
                // after one of the new size: drain blocking, then
                // start the comparison chain over, as the
                // synchronous path does by dropping `previous`.
                drop(inner);
                drain(state);
                let mut inner = state.inner.lock().unwrap();
                if inner.disabled {
                    return Ok(AsyncOutcome::Sync(inner.counted.take()));
                }
                inner.decider.reset();
                inner.counted = None;
                inner.submitted = None;
                break inner;
            }
            if inner.pending.len() >= RING {
                // The ring is full and the oldest verdict has not
                // landed: block on that one only. This is the
                // synchronous stall, reached only when the GPU
                // queue is a full ring behind.
                inner.stats.stalls += 1;
                drop(inner);
                resolve_oldest(state);
                resolve_ready(state);
                continue;
            }
            break inner;
        };
        let frame = match pool.take(&self.device, size) {
            Ok(frame) => frame,
            Err(accepted) => return Ok(AsyncOutcome::Done(accepted)),
        };
        let Some(slot) = (0..RING).find(|slot| inner.pending.iter().all(|p| p.slot != *slot))
        else {
            // Unreachable while the stall above holds; dropping the
            // frame as busy is the safe answer if it ever happens.
            return Ok(AsyncOutcome::Done(Accepted::Busy));
        };
        let input = self.input(context, source, source_size)?;
        let reference = inner.submitted.clone();
        let previous = reference.as_ref().map(|reference| reference.view.clone());
        self.dispatch(
            context,
            input,
            previous,
            &frame,
            &inner.slots[slot].view,
            size,
        );
        unsafe {
            context.CopyResource(&inner.slots[slot].read, &inner.slots[slot].flag);
            // Without the flush the queued work may sit in the
            // command buffer until the next callback, and the
            // resolver's map would keep reporting still-drawing.
            context.Flush();
        }
        inner.pending.push_back(Pending {
            frame: frame.clone(),
            reference,
            slot,
            composed,
            size,
        });
        inner.submitted = Some(frame);
        inner.stats.submitted += 1;
        state.wake.notify_all();
        Ok(AsyncOutcome::Done(Accepted::Pending))
    }
}

enum AsyncOutcome {
    Done(Accepted),
    /// Async is off; classify this frame synchronously against the
    /// last counted frame.
    Sync(Option<Arc<GpuFrame>>),
}

impl Drop for Frames {
    fn drop(&mut self) {
        // Backstop only: `shutdown_async` joins the resolver. If the
        // receiver goes away without it, still tell the thread to
        // stop so it releases the sink (and with it the session).
        if let Some(state) = &self.async_state {
            let _inner = state.inner.lock().unwrap();
            state.stopped.store(true, Ordering::Release);
            drop(_inner);
            state.wake.notify_all();
        }
    }
}

/// The resolver thread: the timeout path that guarantees the last
/// frame of a scene that went static is still delivered, since no
/// further capture callback may ever arrive for it. It polls the
/// oldest pending flag with a non-waiting map roughly every
/// millisecond while anything is pending, and sleeps on the condvar
/// otherwise. A dedicated thread, rather than the session worker,
/// because delivery needs the source clock and the crosshair watch,
/// which live on the capture side; moving those into the worker
/// would touch far more of the pipeline than this flag warrants.
fn resolver(state: &AsyncState) {
    // Delivery latency here is frame latency: a verdict resolved
    // late is a frame shown late.
    let _mmcss = crate::mmcss::games();
    loop {
        {
            let inner = state.inner.lock().unwrap();
            if state.stopped.load(Ordering::Acquire) {
                drop(inner);
                // Backstop for a receiver dropped without
                // shutdown_async: never drop pending frame Arcs
                // while their dispatches may still be queued.
                abandon(state);
                return;
            }
            if inner.disabled || inner.pending.is_empty() {
                // Timed as a backstop: a lost wakeup must not park
                // this thread (and shutdown's join) forever.
                drop(
                    state
                        .wake
                        .wait_timeout(inner, Duration::from_millis(50))
                        .unwrap()
                        .0,
                );
                continue;
            }
        }
        resolve_ready(state);
        let inner = state.inner.lock().unwrap();
        if !inner.disabled && !inner.pending.is_empty() {
            // The oldest verdict has not landed yet (or another
            // thread is delivering it); check again shortly instead
            // of blocking on it, so a hung GPU queue stalls only the
            // ring-full submit path, never this thread's shutdown.
            drop(
                state
                    .wake
                    .wait_timeout(inner, Duration::from_millis(1))
                    .unwrap()
                    .0,
            );
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resolve {
    /// Every verdict whose readback has landed, oldest first.
    Ready,
    /// All pending verdicts, blocking on each readback.
    Drain,
    /// The oldest verdict only, blocking (the ring-full stall).
    Oldest,
}

/// Deliver every pending verdict whose readback has landed, oldest
/// first. Stops at the first that is still drawing: verdicts are
/// decided strictly in submission order, because the decider's aside
/// mask is only meaningful sequentially.
fn resolve_ready(state: &AsyncState) {
    deliver_loop(state, Resolve::Ready);
}

/// Deliver all pending verdicts, blocking on each readback. Used on
/// a size change and on shutdown, where order matters more than the
/// stall. Waits out a deliverer already in flight rather than
/// overtaking it. A readback error disables the async path.
fn drain(state: &AsyncState) {
    loop {
        {
            let mut inner = state.inner.lock().unwrap();
            while inner.delivering {
                inner = state.delivered.wait(inner).unwrap();
            }
            if inner.pending.is_empty() {
                return;
            }
        }
        deliver_loop(state, Resolve::Drain);
    }
}

/// Block until the oldest verdict is delivered and a ring slot is
/// free, or the path disabled itself trying.
fn resolve_oldest(state: &AsyncState) {
    loop {
        {
            let mut inner = state.inner.lock().unwrap();
            while inner.delivering && inner.pending.len() >= RING && !inner.disabled {
                inner = state.delivered.wait(inner).unwrap();
            }
            if inner.disabled || inner.pending.len() < RING {
                return;
            }
        }
        deliver_loop(state, Resolve::Oldest);
    }
}

/// Abandon pending verdicts without delivering them (the session is
/// stopping): wait out any deliverer, then blocking-map each
/// pending slot so the queued dispatch is known complete before
/// its frame Arc is dropped. A slot whose blocking map still fails
/// has its frames quarantined in the state instead, so the pool
/// can never recycle a texture the GPU may still be writing.
fn abandon(state: &AsyncState) {
    let pending: Vec<Pending> = {
        let mut inner = state.inner.lock().unwrap();
        while inner.delivering {
            inner = state.delivered.wait(inner).unwrap();
        }
        inner.counted = None;
        inner.submitted = None;
        inner.pending.drain(..).collect()
    };
    if pending.is_empty() {
        return;
    }
    let reads: Vec<ID3D11Buffer> = {
        let inner = state.inner.lock().unwrap();
        pending
            .iter()
            .map(|pending| inner.slots[pending.slot].read.clone())
            .collect()
    };
    let mut quarantined = Vec::new();
    for (pending, read) in pending.into_iter().zip(reads) {
        if !matches!(map_flag(&state.context, &read, true), Ok(Some(_))) {
            quarantined.push(pending.frame);
            quarantined.extend(pending.reference);
        }
    }
    if !quarantined.is_empty() {
        state.inner.lock().unwrap().quarantined.extend(quarantined);
    }
}

/// The one deliverer: claims the role under the lock, then maps,
/// decides and calls the sink outside it, so delivery neither
/// stalls submits behind the sink's locks nor waits on the inner
/// lock while holding session state. Verdict order is submission
/// order because only the claimed deliverer pops `pending`, and
/// the decider travels with the role. A readback error disables
/// async dedup and drains the ring blocking, delivering what is
/// still readable; if even that fails, the rest are abandoned via
/// the quarantine in `abandon_pending`, the counted frame is
/// forgotten, and the synchronous path resumes with a forced `New`.
fn deliver_loop(state: &AsyncState, mode: Resolve) {
    let mut decider = {
        let mut inner = state.inner.lock().unwrap();
        if inner.delivering || inner.pending.is_empty() {
            return;
        }
        if inner.disabled && mode == Resolve::Ready {
            return;
        }
        inner.delivering = true;
        std::mem::take(&mut inner.decider)
    };
    let mut blocking = mode != Resolve::Ready;
    let mut resolved_one = false;
    'deliver: loop {
        let read = {
            let inner = state.inner.lock().unwrap();
            match inner.pending.front() {
                Some(front) if !(mode == Resolve::Oldest && resolved_one && !inner.disabled) => {
                    inner.slots[front.slot].read.clone()
                }
                _ => break 'deliver,
            }
        };
        match map_flag(&state.context, &read, blocking) {
            Ok(Some(changed)) => {
                let pending = {
                    let mut inner = state.inner.lock().unwrap();
                    inner.pending.pop_front().expect("only the deliverer pops")
                };
                deliver(state, &mut decider, pending, changed);
                resolved_one = true;
            }
            Ok(None) if !blocking => break 'deliver,
            failed => {
                let why = match failed {
                    Ok(None) => "blocking flag readback reported still-drawing".to_owned(),
                    Err(error) => format!("flag readback failed: {error:#}"),
                    Ok(Some(_)) => unreachable!(),
                };
                let already_disabled = {
                    let mut inner = state.inner.lock().unwrap();
                    let already = inner.disabled;
                    if !already {
                        inner.disabled = true;
                        crate::diagnostics::event(
                            "warn",
                            "capture.async_dedup_disabled",
                            None,
                            format!(
                                "{why}; draining {} pending, then synchronous",
                                inner.pending.len()
                            ),
                        );
                    }
                    already
                };
                if already_disabled {
                    // Even the blocking drain cannot read this slot:
                    // abandon what is left, quarantining frames
                    // whose completion cannot be proven.
                    abandon_pending(state);
                    break 'deliver;
                }
                // Drain the rest blocking, delivering what is readable.
                blocking = true;
            }
        }
    }
    let mut inner = state.inner.lock().unwrap();
    inner.decider = decider;
    inner.delivering = false;
    if inner.disabled {
        inner.submitted = None;
        log_stats(&inner, "disabled");
    }
    drop(inner);
    state.delivered.notify_all();
    state.wake.notify_all();
}

/// Abandon the pending queue from inside the deliverer role: same
/// completion wait and quarantine as `abandon`, without waiting on
/// a deliverer (this thread is it).
fn abandon_pending(state: &AsyncState) {
    let pending: Vec<Pending> = {
        let mut inner = state.inner.lock().unwrap();
        inner.counted = None;
        inner.submitted = None;
        inner.pending.drain(..).collect()
    };
    let reads: Vec<ID3D11Buffer> = {
        let inner = state.inner.lock().unwrap();
        pending
            .iter()
            .map(|pending| inner.slots[pending.slot].read.clone())
            .collect()
    };
    let mut quarantined = Vec::new();
    for (pending, read) in pending.into_iter().zip(reads) {
        if !matches!(map_flag(&state.context, &read, true), Ok(Some(_))) {
            quarantined.push(pending.frame);
            quarantined.extend(pending.reference);
        }
    }
    if !quarantined.is_empty() {
        state.inner.lock().unwrap().quarantined.extend(quarantined);
    }
}

/// Decide one resolved frame and hand it to the sink, outside the
/// inner lock. The readback landing proves the dispatch that wrote
/// the frame has completed, so delivering it now carries the same
/// guarantee the synchronous blocking map gave.
fn deliver(state: &AsyncState, decider: &mut Decider, pending: Pending, changed: Changed) {
    assert_eq!(pending.size, pending.frame.size);
    let changed = pending.reference.is_some().then_some(changed);
    let verdict = decider.decide(changed, &mut |mask| {
        state.sink.counts(pending.composed, mask)
    });
    state
        .sink
        .delivered(&state.context, verdict, &pending.frame, pending.composed);
    let mut inner = state.inner.lock().unwrap();
    inner.stats.resolved += 1;
    match verdict {
        Verdict::New => {
            inner.stats.new += 1;
            inner.counted = Some(pending.frame.clone());
        }
        Verdict::Repeat => inner.stats.repeat += 1,
        Verdict::Aside => inner.stats.aside += 1,
    }
    if inner.stats.resolved - inner.logged_at >= 600 {
        inner.logged_at = inner.stats.resolved;
        log_stats(&inner, "running");
    }
}

fn log_stats(inner: &AsyncInner, when: &str) {
    let stats = &inner.stats;
    if stats.submitted == 0 {
        return;
    }
    crate::diagnostics::event(
        "info",
        "capture.async_dedup",
        None,
        format!(
            "{when}: submitted {}, resolved {}, stalls {}, new {}, repeat {}, aside {}, pending {}",
            stats.submitted,
            stats.resolved,
            stats.stalls,
            stats.new,
            stats.repeat,
            stats.aside,
            inner.pending.len(),
        ),
    );
}

/// Read one flag staging buffer. `Ok(None)` is still-drawing, only
/// possible for a non-waiting map.
fn map_flag(
    context: &ID3D11DeviceContext,
    read: &ID3D11Buffer,
    blocking: bool,
) -> Result<Option<Changed>> {
    let flags = if blocking {
        0
    } else {
        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32
    };
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        match context.Map(read, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) {
            Ok(()) => {
                if mapped.pData.is_null() {
                    context.Unmap(read, 0);
                    anyhow::bail!("Invalid comparison readback");
                }
                let changed = *mapped.pData.cast::<Changed>();
                context.Unmap(read, 0);
                Ok(Some(changed))
            }
            Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn compare_shader() -> Result<&'static [u8]> {
    static SHADER: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
    let compiled = SHADER.get_or_init(|| {
        let source: &[u8] =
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
        ;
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
