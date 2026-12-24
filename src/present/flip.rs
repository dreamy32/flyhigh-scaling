use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct3D11::{
                D3D11_BOX, ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
                CreateDXGIFactory1, CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS,
                DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_FRAME_STATISTICS, DXGI_MWA_NO_ALT_ENTER,
                DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING,
                DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIFactory1,
                IDXGIFactory2, IDXGIFactory5, IDXGIOutput, IDXGISwapChain1,
            },
        },
    },
    core::{BOOL, Interface},
};

use std::collections::{HashMap, VecDeque};

use crate::{
    session::{Picture, Pixels},
    video_area::pixels,
    zones::GridRect,
};

const BUFFERS: u32 = 3;
const RECENT: usize = 1;
const MOVE_AFTER: u32 = 120;

pub(super) struct Flip {
    device: Option<(ID3D11Device, ID3D11DeviceContext)>,
    own: bool,
    foreign: u32,
    factory: IDXGIFactory2,
    swapchain: Option<(IDXGISwapChain1, (u32, u32))>,
    tearing: bool,
    tears: bool,
    opened: Option<HashMap<u64, ID3D11Texture2D>>,
    recent: VecDeque<Picture>,
    presents: VecDeque<(u32, std::time::Instant)>,
    lag_told: Option<u32>,
    overlay: Option<(std::sync::Arc<super::overlay::Image>, u64)>,
    painter: Option<super::overlay::Painter>,
    overlay_failed: bool,
    borders_failed: bool,
    cursor: Option<super::cursor::Drawn>,
    cursor_painter: Option<super::overlay::Painter>,
    pub(super) cursor_failed: bool,
}

const PRESENTS: usize = 16;

impl Flip {
    pub(super) fn new(tearing: bool) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let tearing = tearing && allows_tearing(&factory);
            Ok(Self {
                device: None,
                own: false,
                foreign: 0,
                factory,
                swapchain: None,
                tearing,
                tears: tearing,
                opened: Some(HashMap::new()),
                recent: VecDeque::new(),
                presents: VecDeque::new(),
                lag_told: None,
                overlay: None,
                painter: None,
                overlay_failed: false,
                borders_failed: false,
                cursor: None,
                cursor_painter: None,
                cursor_failed: false,
            })
        }
    }

    pub(super) fn set_overlay(&mut self, image: Option<super::overlay::Image>) {
        let version = self.overlay.as_ref().map_or(0, |(_, version)| version + 1);
        self.overlay = image.map(|image| (std::sync::Arc::new(image), version));
    }

    pub(super) fn set_cursor(&mut self, cursor: Option<super::cursor::Drawn>) {
        self.cursor = cursor;
    }

    /// Whether frames go to the screen in the middle of a refresh, where the swap chain allows it.
    pub(super) fn set_tears(&mut self, tears: bool) {
        self.tears = self.tearing && tears;
    }

    pub(super) fn tearing(&self) -> bool {
        self.tearing
    }

    pub(super) fn display_lag(&mut self) -> Option<std::time::Duration> {
        let (swapchain, _) = self.swapchain.as_ref()?;
        let mut stats = DXGI_FRAME_STATISTICS::default();
        unsafe { swapchain.GetFrameStatistics(&mut stats) }.ok()?;
        if self.lag_told == Some(stats.PresentCount) {
            return None;
        }
        let presented = self
            .presents
            .iter()
            .find(|(count, _)| *count == stats.PresentCount)?
            .1;
        let shown = instant_from_qpc(stats.SyncQPCTime)?;
        self.lag_told = Some(stats.PresentCount);
        Some(shown.saturating_duration_since(presented))
    }

    fn forget_presents(&mut self) {
        self.presents.clear();
        self.lag_told = None;
    }

    pub(super) fn presentation_mode(&self) -> Option<i32> {
        use windows::Win32::Graphics::Dxgi::{DXGI_FRAME_STATISTICS_MEDIA, IDXGISwapChainMedia};
        let media: IDXGISwapChainMedia = self.swapchain.as_ref()?.0.cast().ok()?;
        let mut stats = DXGI_FRAME_STATISTICS_MEDIA::default();
        unsafe { media.GetFrameStatisticsMedia(&mut stats) }.ok()?;
        Some(stats.CompositionMode.0)
    }

    fn choose_device(&mut self, frame: &Picture) -> Result<()> {
        let captured = match &frame.pixels {
            Pixels::Gpu(gpu) => Some(gpu.device()),
            Pixels::Cpu(_) => None,
        };
        let current = self.device.as_ref().map(|(device, _)| device.as_raw());
        let wanted = match captured {
            Some(device) if current == Some(device.as_raw()) => {
                self.foreign = 0;
                return Ok(());
            }
            Some(device) => {
                self.foreign += 1;
                if current.is_some() && !self.own && self.foreign < MOVE_AFTER {
                    return Ok(());
                }
                Some(device.clone())
            }
            None if current.is_some() => return Ok(()),
            None => None,
        };
        if let Some((_, context)) = self.device.take() {
            self.swapchain = None;
            unsafe {
                context.ClearState();
                context.Flush();
            }
        }
        self.opened = self.opened.take().map(|_| HashMap::new());
        self.own = wanted.is_none();
        self.foreign = 0;
        let device = match wanted {
            Some(device) => device,
            None => crate::gpu_frames::hardware_device()?.0,
        };
        let context = unsafe { device.GetImmediateContext()? };
        self.device = Some((device, context));
        Ok(())
    }

    pub(super) fn draw(
        &mut self,
        window: HWND,
        frame: &Picture,
        area: Option<GridRect>,
    ) -> Result<()> {
        self.choose_device(frame)?;
        let (device, context) = self.device.clone().context("No Direct3D 11 device")?;
        let part = area.map(|area| pixels(area, (frame.width, frame.height)));
        let size = part.map_or((frame.width, frame.height), |(left, top, right, bottom)| {
            (right - left, bottom - top)
        });
        let flags = if self.tearing {
            DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
        } else {
            DXGI_SWAP_CHAIN_FLAG(0)
        };
        unsafe {
            match &self.swapchain {
                Some((swapchain, current)) if *current != size => {
                    swapchain.ResizeBuffers(
                        BUFFERS,
                        size.0,
                        size.1,
                        DXGI_FORMAT_R8G8B8A8_UNORM,
                        flags,
                    )?;
                    self.swapchain = Some((swapchain.clone(), size));
                    self.forget_presents();
                }
                Some(_) => {}
                None => {
                    let description = DXGI_SWAP_CHAIN_DESC1 {
                        Width: size.0,
                        Height: size.1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: BUFFERS,
                        Scaling: DXGI_SCALING_STRETCH,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                        Flags: flags.0 as u32,
                        ..Default::default()
                    };
                    let swapchain = self
                        .factory
                        .CreateSwapChainForHwnd(&device, window, &description, None, None)
                        .context("Swap chain")?;
                    let _ = self
                        .factory
                        .MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
                    self.swapchain = Some((swapchain, size));
                    self.forget_presents();
                }
            }
            let swapchain = self.swapchain.as_ref().unwrap().0.clone();
            let buffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
            match self.captured(&device, &frame.pixels) {
                Some(texture) => match part {
                    None => context.CopyResource(&buffer, &texture),
                    Some((left, top, right, bottom)) => {
                        let part = D3D11_BOX {
                            left,
                            top,
                            front: 0,
                            right,
                            bottom,
                            back: 1,
                        };
                        context.CopySubresourceRegion(
                            &buffer,
                            0,
                            0,
                            0,
                            0,
                            &texture,
                            0,
                            Some(&part),
                        );
                    }
                },
                None => {
                    let pixels = frame.pixels.bytes()?;
                    let (left, top) = part.map_or((0, 0), |(left, top, ..)| (left, top));
                    let first = (top as usize * frame.width as usize + left as usize) * 4;
                    context.UpdateSubresource(
                        &buffer,
                        0,
                        None,
                        pixels[first..].as_ptr().cast(),
                        frame.width * 4,
                        0,
                    );
                }
            }
            if super::borders::shown() && !self.borders_failed {
                let part = part.is_some();
                let drawn =
                    super::borders::draw(&device, &context, &buffer, size, frame.height, part);
                if let Err(error) = drawn {
                    crate::diagnostics::event("warn", "borders.failed", None, format!("{error:#}"));
                    self.borders_failed = true;
                }
            }
            if let Some((image, version)) = self.overlay.clone()
                && !self.overlay_failed
            {
                if self.painter.as_ref().is_none_or(|p| p.device() != &device) {
                    self.painter = super::overlay::Painter::new(&device).ok();
                }
                let painted = match self.painter.as_mut() {
                    Some(painter) => {
                        let place = (image.left as i32, image.top as i32);
                        painter.paint(&context, &buffer, &image, version, place)
                    }
                    None => Err(anyhow::anyhow!("no overlay painter")),
                };
                if let Err(error) = painted {
                    crate::diagnostics::event("warn", "overlay.failed", None, format!("{error:#}"));
                    self.overlay_failed = true;
                }
            }
            if let Some(cursor) = &self.cursor
                && !self.cursor_failed
            {
                if self
                    .cursor_painter
                    .as_ref()
                    .is_none_or(|p| p.device() != &device)
                {
                    self.cursor_painter = super::overlay::Painter::new(&device).ok();
                }
                let painted = match self.cursor_painter.as_mut() {
                    Some(painter) => {
                        painter.paint(&context, &buffer, &cursor.image, cursor.version, cursor.at)
                    }
                    None => Err(anyhow::anyhow!("no cursor painter")),
                };
                if let Err(error) = painted {
                    crate::diagnostics::event("warn", "cursor.failed", None, format!("{error:#}"));
                    self.cursor_failed = true;
                }
            }
            let present = if self.tears {
                DXGI_PRESENT_ALLOW_TEARING
            } else {
                DXGI_PRESENT(0)
            };
            swapchain.Present(0, present).ok()?;
            if let Ok(count) = swapchain.GetLastPresentCount() {
                self.presents.push_back((count, std::time::Instant::now()));
                if self.presents.len() > PRESENTS {
                    self.presents.pop_front();
                }
            }
        }
        self.recent.push_back(frame.clone());
        if self.recent.len() > RECENT {
            self.recent.pop_front();
        }
        Ok(())
    }

    fn captured(&mut self, device: &ID3D11Device, pixels: &Pixels) -> Option<ID3D11Texture2D> {
        let Pixels::Gpu(frame) = pixels else {
            return None;
        };
        if frame.device().as_raw() == device.as_raw() {
            return Some(frame.texture().clone());
        }
        let opened = self.opened.as_mut()?;
        if let Some(texture) = opened.get(&frame.id) {
            return Some(texture.clone());
        }
        let texture = device
            .cast::<ID3D11Device1>()
            .map_err(anyhow::Error::from)
            .and_then(|device| frame.open(&device));
        match texture {
            Ok(texture) => {
                if opened.len() >= 96 {
                    opened.clear();
                }
                opened.insert(frame.id, texture.clone());
                Some(texture)
            }
            Err(error) => {
                crate::diagnostics::event(
                    "warn",
                    "present.shared_frames_unavailable",
                    None,
                    format!("{error:#}"),
                );
                self.opened = None;
                None
            }
        }
    }
}

fn allows_tearing(factory: &IDXGIFactory2) -> bool {
    let Ok(factory) = factory.cast::<IDXGIFactory5>() else {
        return false;
    };
    let mut allowed = BOOL(0);
    unsafe {
        factory.CheckFeatureSupport(
            DXGI_FEATURE_PRESENT_ALLOW_TEARING,
            (&raw mut allowed).cast(),
            size_of::<BOOL>() as u32,
        )
    }
    .is_ok()
        && allowed.as_bool()
}

fn instant_from_qpc(counter: i64) -> Option<std::time::Instant> {
    use windows::Win32::System::Performance::QueryPerformanceCounter;
    let now = std::time::Instant::now();
    let frequency = crate::capture::qpc_frequency()?;
    let mut current = 0_i64;
    unsafe { QueryPerformanceCounter(&mut current) }.ok()?;
    let ago = current.checked_sub(counter)?;
    if !(0..=frequency).contains(&ago) {
        return None;
    }
    now.checked_sub(std::time::Duration::from_nanos(
        (i128::from(ago) * 1_000_000_000 / i128::from(frequency)) as u64,
    ))
}

const INTERVALS: usize = 32;
const MIN_REFRESH: std::time::Duration = std::time::Duration::from_millis(2);
const MAX_REFRESH: std::time::Duration = std::time::Duration::from_millis(50);

pub(super) struct VBlank {
    output: Option<IDXGIOutput>,
    pub(super) monitor: Option<isize>,
    last: Option<std::time::Instant>,
    intervals: VecDeque<std::time::Duration>,
}

impl VBlank {
    pub(super) fn new(monitor: Option<isize>) -> Self {
        let output = monitor.and_then(|monitor| unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            for adapter in 0.. {
                let adapter = factory.EnumAdapters1(adapter).ok()?;
                for index in 0.. {
                    let Ok(output) = adapter.EnumOutputs(index) else {
                        break;
                    };
                    if output
                        .GetDesc()
                        .is_ok_and(|desc| desc.Monitor.0 as isize == monitor)
                    {
                        return Some(output);
                    }
                }
            }
            None
        });
        Self {
            output,
            monitor,
            last: None,
            intervals: VecDeque::new(),
        }
    }

    pub(super) fn wait(&mut self) -> bool {
        let waited = self
            .output
            .as_ref()
            .is_some_and(|output| unsafe { output.WaitForVBlank() }.is_ok());
        let now = std::time::Instant::now();
        match self.last.replace(now).filter(|_| waited) {
            Some(last) => {
                let interval = now.saturating_duration_since(last);
                if (MIN_REFRESH..=MAX_REFRESH).contains(&interval) {
                    self.intervals.push_back(interval);
                    if self.intervals.len() > INTERVALS {
                        self.intervals.pop_front();
                    }
                }
            }
            None if !waited => self.intervals.clear(),
            None => {}
        }
        waited
    }

    pub(super) fn period(&self) -> Option<std::time::Duration> {
        (self.intervals.len() >= INTERVALS / 2)
            .then(|| self.intervals.iter().min().copied())
            .flatten()
    }
}
