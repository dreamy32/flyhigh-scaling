use super::*;
use std::sync::Arc;
use windows::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{GetDC, GetPixel, ReleaseDC},
    System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
};

#[test]
#[ignore = "shows a red square on the interactive desktop for a moment"]
fn overlay_is_visible_scaled_and_click_through() {
    let monitor = crate::capture::monitors().unwrap()[0].target;
    let bounds = RECT {
        left: 100,
        top: 100,
        right: 300,
        bottom: 300,
    };
    let (window, mut presenter) = open_output(monitor, bounds, false, false, false).unwrap();
    assert_eq!(presenter.name(), "DXGI flip");
    unsafe {
        SetWindowDisplayAffinity(window.0, WDA_NONE).unwrap();
    }
    let mut pixels = vec![0_u8; 100 * 100 * 4];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [255, 0, 0, 255];
    }
    let frame = Picture {
        sequence: 1,
        width: 100,
        height: 100,
        arrived: Instant::now(),
        pixels: crate::session::Pixels::Cpu(Arc::from(pixels)),
        held: None,
    };
    assert!(
        presenter
            .draw(window.0, &frame, Default::default())
            .unwrap()
    );
    unsafe {
        let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
    }
    let until = Instant::now() + Duration::from_millis(300);
    let mut message = MSG::default();
    while Instant::now() < until {
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (corner, center, under) = unsafe {
        let screen = GetDC(None);
        let colors = (GetPixel(screen, 290, 290), GetPixel(screen, 200, 200));
        ReleaseDC(None, screen);
        (
            colors.0,
            colors.1,
            WindowFromPoint(POINT { x: 200, y: 200 }),
        )
    };
    println!("center {:06x}, corner {:06x}", center.0, corner.0);
    assert_eq!(center.0, 0x0000_00ff, "the frame is on screen");
    assert_eq!(
        corner.0, 0x0000_00ff,
        "the 100 px frame fills the 200 px window"
    );
    assert_ne!(under, window.0, "clicks pass through to the window below");
    let mut center_at = |alpha: u8| unsafe {
        SetLayeredWindowAttributes(window.0, COLORREF(0), alpha, LWA_ALPHA).unwrap();
        presenter
            .draw(window.0, &frame, Default::default())
            .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let screen = GetDC(None);
        let color = GetPixel(screen, 200, 200);
        ReleaseDC(None, screen);
        color.0
    };
    assert_ne!(center_at(0), 0x0000_00ff, "stepped aside");
    assert_eq!(center_at(255), 0x0000_00ff, "and back");
}

#[test]
#[ignore = "covers a monitor with a still copy of itself for about six seconds"]
fn display_lag_by_way_of_presenting() {
    let wanted = std::env::var("FLYHIGHSCALING_LAG_MONITOR").unwrap();
    let source = crate::capture::monitors()
        .unwrap()
        .into_iter()
        .find(|source| source.label.contains(&wanted))
        .unwrap();
    let target = source.target;
    let bounds = target.bounds().unwrap();
    let size = (
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
    );
    let frame = Picture {
        sequence: 1,
        width: size.0,
        height: size.1,
        arrived: Instant::now(),
        pixels: crate::session::Pixels::Cpu(Arc::from(screen_copy(bounds, size))),
        held: None,
    };
    println!("{} at {} Hz", source.label, target.refresh_hz());
    let _capture = std::env::var_os("FLYHIGHSCALING_LAG_CAPTURE").map(|_| capture_monitor(target));
    let _game = std::env::var_os("FLYHIGHSCALING_LAG_GAME").map(|_| Game::start(bounds));
    let _cursor = std::env::var_os("FLYHIGHSCALING_LAG_CURSOR").map(|_| Circling::start(bounds));
    for tearing in [false, true] {
        let (window, presenter) = open_output(target, bounds, false, tearing, false).unwrap();
        let Presenter::Flip(mut flip) = presenter else {
            panic!("no swap chain");
        };
        let mut vblank = VBlank::new(target.monitor());
        let timer = Timer::new();
        let period = Duration::from_secs_f64(1.0 / f64::from(target.refresh_hz().max(30)));
        let (mut lags, mut modes) = (Vec::new(), [0_u32; 4]);
        let until = Instant::now() + Duration::from_secs(3);
        let mut message = MSG::default();
        while Instant::now() < until {
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            assert!(vblank.wait());
            let period = vblank.period().map_or(period, |p| p.min(period));
            timer.sleep(period.saturating_sub(PRESENT_LEAD));
            flip.draw(window.0, &frame, Default::default()).unwrap();
            unsafe {
                let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
            }
            lags.extend(flip.display_lag());
            if let Some(mode) = flip.presentation_mode().filter(|m| (0..4).contains(m)) {
                modes[mode as usize] += 1;
            }
        }
        lags.sort();
        let at = |q: f64| lags[((lags.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
        println!(
            "{}: {} presents matched, Present to screen p10 {:.2} / p50 {:.2} / p90 {:.2} ms; \
             modes (composed, plane, none, failed) {modes:?}",
            Presenter::Flip(flip).name(),
            lags.len(),
            at(0.1),
            at(0.5),
            at(0.9)
        );
        if tearing {
            assert!(
                at(0.5) < 2.0,
                "a frame with tearing allowed waited for a refresh"
            );
        }
    }
}

fn screen_copy(bounds: RECT, size: (u32, u32)) -> Vec<u8> {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0 as i32,
                biHeight: -(size.1 as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, bitmap.into());
        BitBlt(
            dc,
            0,
            0,
            size.0 as i32,
            size.1 as i32,
            Some(screen),
            bounds.left,
            bounds.top,
            SRCCOPY,
        )
        .unwrap();
        let mut rgba =
            std::slice::from_raw_parts(bits.cast::<u8>(), (size.0 * size.1 * 4) as usize).to_vec();
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        crate::gpu_frames::swap_red_blue(&mut rgba);
        rgba
    }
}

fn capture_monitor(target: Target) -> windows_capture::capture::CaptureControl<Discard, String> {
    use windows_capture::{capture::GraphicsCaptureApiHandler, monitor::Monitor, settings::*};
    let Target::Monitor(raw) = target else {
        panic!("a monitor")
    };
    let settings = Settings::new(
        Monitor::from_raw_hmonitor(raw as _),
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (),
    );
    Discard::start_free_threaded(settings).unwrap()
}

struct Discard;

impl windows_capture::capture::GraphicsCaptureApiHandler for Discard {
    type Flags = ();
    type Error = String;
    fn new(_: windows_capture::capture::Context<()>) -> Result<Self, String> {
        Ok(Self)
    }
    fn on_frame_arrived(
        &mut self,
        _: &mut windows_capture::frame::Frame<'_>,
        _: windows_capture::graphics_capture_api::InternalCaptureControl,
    ) -> Result<(), String> {
        Ok(())
    }
}

struct Game {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    presents: Arc<std::sync::Mutex<Vec<Instant>>>,
}

impl Game {
    fn start(bounds: RECT) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let presents = Arc::new(std::sync::Mutex::new(Vec::new()));
        let presented = presents.clone();
        let synced = std::env::var("FLYHIGHSCALING_LAG_GAME").as_deref() == Ok("sync");
        let thread = std::thread::spawn(move || unsafe {
            use windows::Win32::Graphics::{Direct3D11::*, Dxgi::Common::*, Dxgi::*};
            let class = WNDCLASSW {
                lpfnWndProc: Some(game_proc),
                lpszClassName: w!("FlyHighScalingLagGame"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("FlyHighScalingLagGame"),
                w!("FlyHighScaling lag game"),
                WS_POPUP | WS_VISIBLE,
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = SetForegroundWindow(window);
            println!(
                "game window in the foreground: {}",
                GetForegroundWindow() == window
            );
            let (device, context) = crate::gpu_frames::hardware_device().unwrap();
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let swapchain = factory
                .CreateSwapChainForHwnd(
                    &device,
                    window,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: (bounds.right - bounds.left) as u32,
                        Height: (bounds.bottom - bounds.top) as u32,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .unwrap();
            let mut message = MSG::default();
            let mut next = Instant::now();
            let mut frame = 0_u32;
            while !stopping.load(Ordering::Acquire) {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                let buffer: ID3D11Texture2D = swapchain.GetBuffer(0).unwrap();
                let mut target = None;
                device
                    .CreateRenderTargetView(&buffer, None, Some(&mut target))
                    .unwrap();
                let red = (frame % 256) as f32 / 255.0;
                let green = (frame / 256 % 256) as f32 / 255.0;
                context.ClearRenderTargetView(&target.unwrap(), &[red, green, 0.5, 1.0]);
                if synced {
                    swapchain.Present(1, DXGI_PRESENT(0)).ok().unwrap();
                } else {
                    swapchain
                        .Present(0, DXGI_PRESENT_ALLOW_TEARING)
                        .ok()
                        .unwrap();
                }
                presented.lock().unwrap().push(Instant::now());
                frame += 1;
                next += Duration::from_micros(16_667);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            drop(swapchain);
            let _ = DestroyWindow(window);
        });
        std::thread::sleep(Duration::from_millis(500));
        Self {
            stop,
            thread: Some(thread),
            presents,
        }
    }

    fn presented(&self, pixel: &[u8]) -> Option<Instant> {
        let number = usize::from(pixel[2]) + usize::from(pixel[1]) * 256;
        let presents = self.presents.lock().unwrap();
        presents
            .iter()
            .enumerate()
            .rev()
            .find(|(n, _)| n % 65536 == number)
            .map(|(_, at)| *at)
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn game_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_SETCURSOR {
            let hidden = std::env::var("FLYHIGHSCALING_LAG_CURSOR").as_deref() == Ok("hidden");
            SetCursor(if hidden {
                None
            } else {
                LoadCursorW(None, IDC_ARROW).ok()
            });
            return LRESULT(1);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

struct Circling {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Circling {
    fn start(bounds: RECT) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            let centre = (
                f64::from(bounds.left + bounds.right) / 2.0,
                f64::from(bounds.top + bounds.bottom) / 2.0,
            );
            let started = Instant::now();
            while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                let turn = started.elapsed().as_secs_f64() * 3.0;
                unsafe {
                    let _ = SetCursorPos(
                        (centre.0 + 300.0 * turn.cos()) as i32,
                        (centre.1 + 300.0 * turn.sin()) as i32,
                    );
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Circling {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[test]
#[ignore = "covers a monitor with a game-like window and a still copy for about ten seconds"]
fn capture_lag_by_way_of_capturing() {
    use std::sync::Mutex;
    let wanted = std::env::var("FLYHIGHSCALING_LAG_MONITOR").unwrap();
    let source = crate::capture::monitors()
        .unwrap()
        .into_iter()
        .find(|source| source.label.contains(&wanted))
        .unwrap();
    let target = source.target;
    let bounds = target.bounds().unwrap();
    let size = (
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
    );
    let still = Picture {
        sequence: 1,
        width: size.0,
        height: size.1,
        arrived: Instant::now(),
        pixels: crate::session::Pixels::Cpu(Arc::from(screen_copy(bounds, size))),
        held: None,
    };
    let game = Arc::new(Game::start(bounds));
    println!("{} at {} Hz", source.label, target.refresh_hz());
    type Seen = Arc<Mutex<Vec<(Instant, Option<Instant>, [u8; 4])>>>;
    for way in ["Windows Graphics Capture", "DXGI desktop duplication"] {
        let seen: Seen = Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let capture: Box<dyn FnOnce()> = if way.starts_with("Windows") {
            let control = capture_monitor_into(target, seen.clone());
            Box::new(move || {
                let _ = control.stop();
            })
        } else {
            let (seen, stopping) = (seen.clone(), stop.clone());
            let Target::Monitor(raw) = target else {
                panic!("a monitor")
            };
            let thread = std::thread::spawn(move || {
                use windows_capture::{dxgi_duplication_api::DxgiDuplicationApi, monitor::Monitor};
                let mut duplication =
                    DxgiDuplicationApi::new(Monitor::from_raw_hmonitor(raw as _)).unwrap();
                while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                    let Ok(mut frame) = duplication.acquire_next_frame(100) else {
                        continue;
                    };
                    let arrived = Instant::now();
                    let composed = qpc_instant(frame.frame_info().LastPresentTime);
                    let Ok(mut buffer) = frame.buffer_crop(8, 8, 12, 12) else {
                        continue;
                    };
                    let raw = buffer.as_raw_buffer();
                    seen.lock().unwrap().push((
                        arrived,
                        composed,
                        [raw[0], raw[1], raw[2], raw[3]],
                    ));
                }
            });
            Box::new(move || {
                stop.store(true, std::sync::atomic::Ordering::Release);
                let _ = thread.join();
            })
        };
        let (window, presenter) = open_output(target, bounds, false, false, false).unwrap();
        let Presenter::Flip(mut flip) = presenter else {
            panic!("no swap chain");
        };
        let mut vblank = VBlank::new(target.monitor());
        let mut message = MSG::default();
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until {
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            assert!(vblank.wait());
            flip.draw(window.0, &still, Default::default()).unwrap();
            unsafe {
                let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
            }
        }
        capture();
        drop(window);
        let seen = seen.lock().unwrap();
        let mut last = None;
        let (mut handed, mut composed) = (Vec::new(), Vec::new());
        for (arrived, at, pixel) in seen.iter() {
            let key = (pixel[1], pixel[2]);
            if last == Some(key) {
                continue;
            }
            last = Some(key);
            let Some(presented) = game.presented(pixel) else {
                continue;
            };
            handed.push(arrived.saturating_duration_since(presented));
            if let Some(at) = at {
                composed.push(at.saturating_duration_since(presented));
            }
        }
        let summary = |mut lags: Vec<Duration>| {
            lags.sort();
            if lags.is_empty() {
                return "none".to_owned();
            }
            let at = |q: f64| lags[((lags.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
            format!(
                "p10 {:.2} / p50 {:.2} / p90 {:.2} ms",
                at(0.1),
                at(0.5),
                at(0.9)
            )
        };
        println!(
            "{way}: {} frames handed over of {} captures; Present to the frame in hand {}; \
             to DWM's composition of it {}",
            handed.len(),
            seen.len(),
            summary(handed),
            summary(composed)
        );
    }
}

fn capture_monitor_into(
    target: Target,
    seen: Arc<std::sync::Mutex<Vec<(Instant, Option<Instant>, [u8; 4])>>>,
) -> windows_capture::capture::CaptureControl<Sampler, String> {
    use windows_capture::{capture::GraphicsCaptureApiHandler, monitor::Monitor, settings::*};
    let Target::Monitor(raw) = target else {
        panic!("a monitor")
    };
    let settings = Settings::new(
        Monitor::from_raw_hmonitor(raw as _),
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        seen,
    );
    Sampler::start_free_threaded(settings).unwrap()
}

struct Sampler(Arc<std::sync::Mutex<Vec<(Instant, Option<Instant>, [u8; 4])>>>);

impl windows_capture::capture::GraphicsCaptureApiHandler for Sampler {
    type Flags = Arc<std::sync::Mutex<Vec<(Instant, Option<Instant>, [u8; 4])>>>;
    type Error = String;
    fn new(context: windows_capture::capture::Context<Self::Flags>) -> Result<Self, String> {
        Ok(Self(context.flags))
    }
    fn on_frame_arrived(
        &mut self,
        frame: &mut windows_capture::frame::Frame<'_>,
        _: windows_capture::graphics_capture_api::InternalCaptureControl,
    ) -> Result<(), String> {
        let arrived = Instant::now();
        let composed = frame.timestamp().ok().and_then(|time| {
            let mut frequency = 0_i64;
            unsafe { QueryPerformanceFrequency(&mut frequency).ok()? };
            qpc_instant((i128::from(time.Duration) * i128::from(frequency) / 10_000_000) as i64)
        });
        let mut buffer = frame.buffer_crop(8, 8, 12, 12).map_err(|e| e.to_string())?;
        let raw = buffer.as_raw_buffer();
        self.0
            .lock()
            .unwrap()
            .push((arrived, composed, [raw[0], raw[1], raw[2], raw[3]]));
        Ok(())
    }
}

fn qpc_instant(counter: i64) -> Option<Instant> {
    let now = Instant::now();
    let (mut current, mut frequency) = (0_i64, 0_i64);
    unsafe {
        QueryPerformanceCounter(&mut current).ok()?;
        QueryPerformanceFrequency(&mut frequency).ok()?;
    }
    let ago = current.checked_sub(counter)?;
    (counter > 0 && frequency > 0 && (0..=frequency).contains(&ago)).then(|| {
        now - Duration::from_nanos((i128::from(ago) * 1_000_000_000 / i128::from(frequency)) as u64)
    })
}

#[test]
#[ignore = "prints this machine's displays"]
fn displays_hardware_composition() {
    use windows::Win32::Graphics::Dxgi::{
        Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM},
        CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput2, IDXGIOutput3, IDXGIOutput6,
    };
    use windows::core::Interface;
    let (device, _) = crate::gpu_frames::hardware_device().unwrap();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
        let mut adapter_index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_index) {
            adapter_index += 1;
            let mut output_index = 0;
            while let Ok(output) = adapter.EnumOutputs(output_index) {
                output_index += 1;
                let desc = output.GetDesc().unwrap();
                let name = String::from_utf16_lossy(&desc.DeviceName)
                    .trim_end_matches('\0')
                    .to_owned();
                let overlays = output
                    .cast::<IDXGIOutput2>()
                    .map(|o| o.SupportsOverlays().as_bool());
                let check = |format| {
                    output
                        .cast::<IDXGIOutput3>()
                        .and_then(|o| o.CheckOverlaySupport(format, &device))
                };
                let composition = output
                    .cast::<IDXGIOutput6>()
                    .and_then(|o| o.CheckHardwareCompositionSupport());
                println!(
                    "{name}: overlays {overlays:?}; RGBA {:?}, BGRA {:?} (1 direct, 2 scaling); hardware composition {composition:?} (1 full screen, 2 windowed, 4 cursor stretched)",
                    check(DXGI_FORMAT_R8G8B8A8_UNORM),
                    check(DXGI_FORMAT_B8G8R8A8_UNORM),
                );
            }
        }
    }
}

#[test]
fn one_odd_presentation_mode_keeps_the_present_path() {
    let mut composition = PastComposition::default();
    assert!(!composition.sample(Some(1)));
    assert!(!composition.sample(Some(2)));
    assert!(composition.sample(Some(1)));
    assert!(composition.sample(Some(0)));
    assert!(composition.sample(Some(2)));
    assert!(composition.sample(Some(0)));
    assert!(composition.sample(None));
    assert!(!composition.sample(Some(3)));
    assert!(!composition.sample(Some(1)));
    assert!(!composition.sample(Some(0)));
}

#[test]
#[ignore = "covers a monitor and moves the cursor for about ten seconds"]
fn the_cursor_in_the_frame_keeps_the_output_off_composition() {
    use windows_capture::{dxgi_duplication_api::DxgiDuplicationApi, monitor::Monitor};
    let wanted = std::env::var("FLYHIGHSCALING_LAG_MONITOR").unwrap();
    let source = crate::capture::monitors()
        .unwrap()
        .into_iter()
        .find(|source| source.label.contains(&wanted))
        .unwrap();
    let target = source.target;
    let Target::Monitor(raw) = target else {
        panic!("a monitor")
    };
    let bounds = target.bounds().unwrap();
    let size = (
        (bounds.right - bounds.left) as u32,
        (bounds.bottom - bounds.top) as u32,
    );
    let grey = vec![120_u8; (size.0 * size.1 * 4) as usize];
    let frame = Picture {
        sequence: 1,
        width: size.0,
        height: size.1,
        arrived: Instant::now(),
        pixels: crate::session::Pixels::Cpu(Arc::from(grey)),
        held: None,
    };
    let _game = Game::start(bounds);
    let (window, presenter) = open_output(target, bounds, false, true, false).unwrap();
    let Presenter::Flip(mut flip) = presenter else {
        panic!("no swap chain");
    };
    let mut vblank = VBlank::new(target.monitor());
    let mut message = MSG::default();
    let mut pointer = cursor::Cursor::new();
    let mut visible = false;
    let mut run = |own: bool, moving: bool, seconds: f64| {
        let started = Instant::now();
        let (mut lags, mut modes, mut drawn) = (Vec::new(), [0_u32; 4], 0);
        while started.elapsed().as_secs_f64() < seconds {
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                let shift = if moving {
                    (started.elapsed().as_millis() / 4 % 200) as i32
                } else {
                    0
                };
                let _ = SetCursorPos(bounds.left + 500 + shift, bounds.top + 400);
            }
            assert!(vblank.wait());
            let now = Instant::now();
            let (image, _) = pointer.tick(
                window.0,
                target,
                bounds,
                Some(size).filter(|_| own && visible),
                now,
            );
            drawn += u32::from(image.is_some());
            flip.set_cursor(image);
            flip.draw(window.0, &frame, Default::default()).unwrap();
            unsafe {
                let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
            }
            visible = true;
            let late = started.elapsed().as_secs_f64() > 0.6;
            if late {
                lags.extend(flip.display_lag());
            }
            if let Some(mode) = flip.presentation_mode().filter(|m| (0..4).contains(m)) {
                pointer.mode(mode, now);
                modes[mode as usize] += u32::from(late);
            }
        }
        lags.sort();
        let at = |q: f64| lags[((lags.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
        println!(
            "own cursor {own}: drawn {drawn}, modes {modes:?}, screen p10 {:.2} p50 {:.2} p90 {:.2} p99 {:.2} ms",
            at(0.1),
            at(0.5),
            at(0.9),
            at(0.99)
        );
        modes
    };
    let system_way = run(false, true, 3.0);
    let own_way = run(true, true, 3.0);
    unsafe { SetWindowDisplayAffinity(window.0, WDA_NONE) }.unwrap();
    let mut look = |own: bool| {
        let watcher = std::thread::spawn(move || {
            let mut duplication =
                DxgiDuplicationApi::new(Monitor::from_raw_hmonitor(raw as _)).unwrap();
            let until = Instant::now() + Duration::from_millis(800);
            let mut pixels = Vec::new();
            while Instant::now() < until {
                if let Ok(mut seen) = duplication.acquire_next_frame(20)
                    && let Ok(mut part) = seen.buffer_crop(480, 380, 544, 444)
                {
                    pixels = part.as_raw_buffer().to_vec();
                }
            }
            pixels
        });
        run(own, false, 0.95);
        watcher.join().unwrap()
    };
    let own = look(true);
    let system = look(false);
    let marked = |pixels: &[u8]| {
        pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[..3].iter().any(|&v| v.abs_diff(120) > 8))
            .count()
    };
    let different = own
        .chunks_exact(4)
        .zip(system.chunks_exact(4))
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 8))
        .count();
    println!(
        "cursor pixels: own {}, system {}, different {different}",
        marked(&own),
        marked(&system)
    );
    assert_eq!(
        different, 0,
        "the cursor in the frame differs from the system's"
    );
    if system_way[0] > system_way[1] {
        assert!(own_way[1] > own_way[0], "still composed: {own_way:?}");
    }
}

#[test]
fn a_steady_factor_changes_only_after_a_second() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut steady = Steady::default();
    assert_eq!(steady.follow(Some(2), at(0)), None);
    assert_eq!(steady.follow(Some(2), at(999)), None);
    assert_eq!(steady.follow(Some(2), at(1000)), Some(2));
    assert_eq!(steady.follow(Some(3), at(1100)), Some(2));
    assert_eq!(steady.follow(Some(2), at(1200)), Some(2));
    assert_eq!(steady.follow(None, at(1300)), Some(2));
    assert_eq!(steady.follow(Some(3), at(2200)), Some(2));
    assert_eq!(steady.follow(Some(3), at(3200)), Some(3));
}

#[test]
fn only_a_window_that_stays_above_the_game_is_named() {
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let cover = cover::Cover::default();
    let shown = |seconds| cover.names(at(seconds));
    cover.see(vec![above("toast.exe", 1)], at(0));
    assert_eq!(shown(11), None);
    cover.see(vec![], at(11));
    cover.see(vec![above("strip.exe", 2)], at(12));
    cover.see(vec![above("toast.exe", 1), above("strip.exe", 3)], at(26));
    assert_eq!(shown(26), None);
    assert_eq!(shown(27).as_deref(), Some("strip.exe"));
    cover.see(vec![], at(28));
    assert_eq!(shown(28), None);
}

fn above(path: &str, process: u32) -> cover::Program {
    cover::Program {
        name: path.into(),
        path: Some(path.into()),
        process,
        windows: Vec::new(),
    }
}

#[test]
fn an_ignored_program_is_not_named() {
    let now = Instant::now();
    let later = now + Duration::from_secs(20);
    let cover = cover::Cover::default();
    let ignored = above("ignored-in-test.exe", 1);
    cover.see(vec![ignored.clone(), above("loud.exe", 2)], now);
    cover::ignore(&ignored);
    assert_eq!(cover.names(later).as_deref(), Some("loud.exe"));
}

#[test]
fn only_the_named_program_is_ended_and_never_windows_itself() {
    let folder = std::env::temp_dir().join(format!("fhs-end-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let exe = folder.join("overlay.exe");
    let root = std::env::var("SystemRoot").unwrap();
    std::fs::copy(format!(r"{root}\System32\PING.EXE"), &exe).unwrap();
    let mut child = std::process::Command::new(&exe)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let path = crate::capture::application_path(child.id());
    let mut other = above(r"d:\another.exe", child.id());
    assert!(!other.end());
    assert!(child.try_wait().unwrap().is_none());
    other.path = Some(format!(r"{root}\explorer.exe"));
    assert!(!other.closable() && !other.end());
    other.path = path;
    assert!(other.closable() && other.end());
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_covering_window_is_named_with_its_maker() {
    let named = |path, name: &str| cover::named(path, name.into());
    assert_eq!(
        named(
            r"c:\program files (x86)\razer\razer cortex\fpsrunner.exe",
            "FPSRunner"
        ),
        "FPSRunner (Razer)"
    );
    assert_eq!(
        named(
            r"c:\program files\nvidia corporation\nvidia app\cef\nvidia overlay.exe",
            "NVIDIA Overlay"
        ),
        "NVIDIA Overlay"
    );
    assert_eq!(named(r"d:\tools\strip.exe", "strip.exe"), "strip.exe");
}

#[test]
fn every_program_above_the_game_is_listed_once() {
    let listed =
        |names: &[Option<&str>]| cover::listed(names.iter().map(|name| name.map(str::to_owned)));
    assert_eq!(listed(&[]), None);
    assert_eq!(
        listed(&[Some("Steam"), Some("FPSRunner"), Some("Steam")]).as_deref(),
        Some("FPSRunner, Steam")
    );
    assert_eq!(listed(&[None]).as_deref(), Some("an unknown program"));
    assert_eq!(
        listed(&[Some("E"), Some("A"), Some("C"), Some("B"), Some("D")]).as_deref(),
        Some("A, B, C, 2 more")
    );
}
