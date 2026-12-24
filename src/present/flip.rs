use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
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

use super::layer::{Layer, Seen};
use crate::{
    session::{Picture, Pixels},
    video_area::Part,
};

const BUFFERS: u32 = 3;
const RECENT: usize = 1;
const MOVE_AFTER: u32 = 120;

/// What of a frame is shown, and how.
#[derive(Clone, Copy, Default)]
pub(super) struct Shows<'a> {
    /// The part with the video; None is all of it.
    pub(super) area: Option<Part>,
    /// The page to put that part on, in the preview.
    pub(super) page: Option<&'a Picture>,
    /// All of the frame is drawn, and the part of it that is seen is the layer's.
    pub(super) layered: bool,
    pub(super) borders: Borders,
}

impl<'a> Shows<'a> {
    fn part(&self, frame: &Picture) -> Option<(u32, u32, u32, u32)> {
        self.area
            .map(|area| area.pixels((frame.width, frame.height)))
    }

    /// One of another size is of before the window changed its own.
    fn under(&self, frame: &Picture) -> Option<&'a Picture> {
        self.page.filter(|page| {
            self.area.is_some() && (page.width, page.height) == (frame.width, frame.height)
        })
    }

    fn size(&self, frame: &Picture) -> (u32, u32) {
        match self.part(frame) {
            Some((left, top, right, bottom)) if self.under(frame).is_none() && !self.layered => {
                (right - left, bottom - top)
            }
            _ => (frame.width, frame.height),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Borders {
    #[default]
    None,
    Whole,
    Video,
}

pub(super) struct Flip {
    device: Option<(ID3D11Device, ID3D11DeviceContext)>,
    own: bool,
    foreign: u32,
    factory: IDXGIFactory2,
    swapchain: Option<(IDXGISwapChain1, (u32, u32))>,
    layered: bool,
    layer: Option<Layer>,
    tearing: bool,
    tears: bool,
    opened: Option<HashMap<u64, ID3D11Texture2D>>,
    recent: VecDeque<Picture>,
    presents: VecDeque<(u32, std::time::Instant)>,
    lag_told: Option<u32>,
    overlay: Option<(std::sync::Arc<super::overlay::Image>, u64)>,
    painter: Option<super::overlay::Painter>,
    overlay_failed: bool,
    cursor: Option<super::cursor::Drawn>,
    cursor_painter: Option<super::overlay::Painter>,
    pub(super) cursor_failed: bool,
}

const PRESENTS: usize = 16;

impl Flip {
    /// With `layered` a part of the window can be shown, see [`Layer`].
    pub(super) fn new(tearing: bool, layered: bool) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let tearing = tearing && !layered && allows_tearing(&factory);
            Ok(Self {
                device: None,
                own: false,
                foreign: 0,
                factory,
                swapchain: None,
                layered,
                layer: None,
                tearing,
                tears: tearing,
                opened: Some(HashMap::new()),
                recent: VecDeque::new(),
                presents: VecDeque::new(),
                lag_told: None,
                overlay: None,
                painter: None,
                overlay_failed: false,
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

    pub(super) fn layered(&self) -> bool {
        self.layered
    }

    /// Shows this part of the window, and how much of what is below it shines through.
    pub(super) fn see(&mut self, part: RECT, window: (u32, u32), opacity: u8) -> Result<()> {
        let (Some(layer), Some((_, size))) = (&mut self.layer, &self.swapchain) else {
            return Ok(());
        };
        layer.show(Seen {
            part,
            opacity,
            scale: (
                window.0 as f32 / size.0 as f32,
                window.1 as f32 / size.1 as f32,
            ),
        })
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
            self.layer = None;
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

    pub(super) fn draw(&mut self, window: HWND, frame: &Picture, shows: Shows<'_>) -> Result<()> {
        self.choose_device(frame)?;
        let (device, context) = self.device.clone().context("No Direct3D 11 device")?;
        let size = shows.size(frame);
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
                    let layered = self.layered.then(|| -> Result<_> {
                        let swapchain = (self.factory).CreateSwapChainForComposition(
                            &device,
                            &description,
                            None,
                        )?;
                        let layer = Layer::new(window, &device, &swapchain)?;
                        Ok((swapchain, layer))
                    });
                    let swapchain = match layered {
                        Some(Ok((swapchain, layer))) => {
                            self.layer = Some(layer);
                            swapchain
                        }
                        failed => {
                            if let Some(Err(error)) = failed {
                                crate::diagnostics::event(
                                    "warn",
                                    "present.layer_unavailable",
                                    None,
                                    format!("{error:#}"),
                                );
                                self.layered = false;
                            }
                            (self.factory)
                                .CreateSwapChainForHwnd(&device, window, &description, None, None)
                                .context("Swap chain")?
                        }
                    };
                    let _ = self
                        .factory
                        .MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
                    self.swapchain = Some((swapchain, size));
                    self.forget_presents();
                }
            }
            let swapchain = self.swapchain.as_ref().unwrap().0.clone();
            let buffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
            self.compose(&device, &context, &buffer, frame, shows)?;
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

    fn compose(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        buffer: &ID3D11Texture2D,
        frame: &Picture,
        shows: Shows<'_>,
    ) -> Result<()> {
        let whole = (frame.width, frame.height);
        let part = shows.part(frame);
        let page = shows.under(frame);
        let at = part
            .filter(|_| page.is_some() || shows.layered)
            .map_or((0, 0), |(left, top, ..)| (left, top));
        unsafe {
            if let Some(page) = page {
                match self.captured(device, &page.pixels) {
                    Some(texture) => context.CopyResource(buffer, &texture),
                    None => context.UpdateSubresource(
                        buffer,
                        0,
                        None,
                        page.pixels.bytes()?.as_ptr().cast(),
                        page.width * 4,
                        0,
                    ),
                }
            }
            match self.captured(device, &frame.pixels) {
                Some(texture) => match part.filter(|_| !shows.layered) {
                    None => context.CopyResource(buffer, &texture),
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
                            buffer,
                            0,
                            at.0,
                            at.1,
                            0,
                            &texture,
                            0,
                            Some(&part),
                        );
                    }
                },
                None => {
                    let pixels = frame.pixels.bytes()?;
                    let (left, top) = part
                        .filter(|_| !shows.layered)
                        .map_or((0, 0), |(left, top, ..)| (left, top));
                    let first = (top as usize * frame.width as usize + left as usize) * 4;
                    let onto = part.filter(|_| page.is_some()).map(|part| D3D11_BOX {
                        left: part.0,
                        top: part.1,
                        front: 0,
                        right: part.2,
                        bottom: part.3,
                        back: 1,
                    });
                    context.UpdateSubresource(
                        buffer,
                        0,
                        onto.as_ref().map(std::ptr::from_ref),
                        pixels[first..].as_ptr().cast(),
                        frame.width * 4,
                        0,
                    );
                }
            }
            if shows.borders != Borders::None && super::borders::shown() {
                let (width, height) = part.map_or(whole, |(left, top, right, bottom)| {
                    (right - left, bottom - top)
                });
                let around = RECT {
                    left: at.0 as i32,
                    top: at.1 as i32,
                    right: (at.0 + width) as i32,
                    bottom: (at.1 + height) as i32,
                };
                let video = shows.borders == Borders::Video;
                let drawn =
                    super::borders::draw(device, context, buffer, around, frame.height, video);
                if let Err(error) = drawn {
                    crate::diagnostics::event("warn", "borders.failed", None, format!("{error:#}"));
                    super::borders::show(false);
                }
            }
            if let Some((image, version)) = self.overlay.clone()
                && !self.overlay_failed
            {
                if self.painter.as_ref().is_none_or(|p| p.device() != device) {
                    self.painter = super::overlay::Painter::new(device).ok();
                }
                let painted = match self.painter.as_mut() {
                    Some(painter) => {
                        let place = (image.left as i32, image.top as i32);
                        painter.paint(context, buffer, &image, version, place)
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
                    .is_none_or(|p| p.device() != device)
                {
                    self.cursor_painter = super::overlay::Painter::new(device).ok();
                }
                let painted = match self.cursor_painter.as_mut() {
                    Some(painter) => {
                        painter.paint(context, buffer, &cursor.image, cursor.version, cursor.at)
                    }
                    None => Err(anyhow::anyhow!("no cursor painter")),
                };
                if let Err(error) = painted {
                    crate::diagnostics::event("warn", "cursor.failed", None, format!("{error:#}"));
                    self.cursor_failed = true;
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Instant};
    use windows::Win32::Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_1},
        Direct3D11::*,
    };

    /// Direct3D on the processor.
    fn warp() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        Ok((
            device.context("WARP device")?,
            context.context("WARP context")?,
        ))
    }

    /// The video's part changes with every frame, and neither the window nor the picture changes its size: Windows would
    /// show the last picture stretched for a moment.
    #[test]
    fn a_part_is_shown_without_a_resize() -> Result<()> {
        use windows::{Win32::UI::WindowsAndMessaging::*, core::w};
        let (device, context) = warp()?;
        let (width, height) = (640_u32, 360_u32);
        // where no monitor is
        let window = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                -9000,
                -9000,
                width as i32,
                height as i32,
                None,
                None,
                None,
                None,
            )?
        };
        let mut flip = Flip::new(true, true)?;
        assert!(!flip.tearing(), "a layer is composed with the rest");
        flip.device = Some((device, context));
        let part = |left, right| Part {
            left,
            top: 20,
            right,
            bottom: 300,
            of: (width, height),
        };
        for (sequence, area) in [part(200, 400), part(100, 500), part(200, 400)]
            .into_iter()
            .enumerate()
        {
            let frame = Picture {
                sequence: sequence as u64,
                width,
                height,
                arrived: Instant::now(),
                pixels: Pixels::Cpu(vec![90; (width * height * 4) as usize].into()),
                held: None,
            };
            let shows = Shows {
                area: Some(area),
                layered: flip.layered(),
                ..Default::default()
            };
            flip.draw(window, &frame, shows)?;
            assert!(flip.layered() && flip.layer.is_some());
            assert_eq!(flip.swapchain.as_ref().unwrap().1, (width, height));
            let seen = RECT {
                left: area.left as i32,
                top: area.top as i32,
                right: area.right as i32,
                bottom: area.bottom as i32,
            };
            flip.see(seen, (width, height), 255)?;
        }
        drop(flip);
        unsafe { DestroyWindow(window)? };
        Ok(())
    }

    /// The preview shows the page as it is, with the video's part from the output.
    #[test]
    fn the_preview_puts_the_video_on_the_page() -> Result<()> {
        let (device, context) = warp()?;
        let (width, height) = (320_u32, 180_u32);
        let picture = |value: u8, gpu: bool| -> Result<Picture> {
            let bytes: Vec<u8> = (0..height * width)
                .flat_map(|at| [value, (at % width) as u8, (at / width) as u8, 255])
                .collect();
            let pixels = if gpu {
                let frame = crate::gpu_frames::GpuFrame::new(&device, (width, height))?;
                unsafe {
                    context.UpdateSubresource(
                        frame.texture(),
                        0,
                        None,
                        bytes.as_ptr().cast(),
                        width * 4,
                        0,
                    );
                }
                Pixels::Gpu(Arc::new(frame))
            } else {
                Pixels::Cpu(bytes.into())
            };
            Ok(Picture {
                sequence: 1,
                width,
                height,
                arrived: Instant::now(),
                pixels,
                held: None,
            })
        };
        let area = Part {
            left: 41,
            top: 27,
            right: 200,
            bottom: 143,
            of: (width, height),
        };
        for gpu in [false, true] {
            let (page, frame) = (picture(10, gpu)?, picture(200, gpu)?);
            let mut flip = Flip::new(false, false)?;
            flip.device = Some((device.clone(), context.clone()));
            for (page, layered, outside) in [
                (Some(&page), false, Some(10)),
                (None, false, None),
                (None, true, Some(200)),
            ] {
                let shows = Shows {
                    area: Some(area),
                    page,
                    layered,
                    ..Default::default()
                };
                let size = shows.size(&frame);
                let (left, top, right, bottom) = (41, 27, 200, 143);
                let texture = |usage, bind: u32, access: u32| -> Result<ID3D11Texture2D> {
                    let mut texture = None;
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
                        Usage: usage,
                        BindFlags: bind,
                        CPUAccessFlags: access,
                        ..Default::default()
                    };
                    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
                    texture.context("texture")
                };
                let target = texture(D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0 as u32, 0)?;
                let copy = texture(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
                flip.compose(&device, &context, &target, &frame, shows)?;
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                unsafe {
                    context.CopyResource(&copy, &target);
                    context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                }
                // without a page the output is the part alone
                let (x0, y0) = if outside.is_some() {
                    (0, 0)
                } else {
                    (left, top)
                };
                for y in 0..size.1 {
                    for x in 0..size.0 {
                        let pixel = unsafe {
                            let at = (y * mapped.RowPitch + x * 4) as usize;
                            mapped.pData.cast::<u8>().add(at).cast::<[u8; 4]>().read()
                        };
                        let (x, y) = (x + x0, y + y0);
                        let video = (left..right).contains(&x) && (top..bottom).contains(&y);
                        let value = if video {
                            200
                        } else {
                            outside.context("only the part")?
                        };
                        assert_eq!(pixel, [value, x as u8, y as u8, 255], "{gpu} {x} {y}");
                    }
                }
                unsafe { context.Unmap(&copy, 0) };
            }
        }
        Ok(())
    }
}
