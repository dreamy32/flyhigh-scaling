use super::*;

fn smoke_generation() -> Generation {
    let content = match std::env::var("FLYHIGHSCALING_SMOKE_CONTENT").as_deref() {
        Ok("game") => Content::Game,
        Ok("video") => Content::Video,
        Ok("anime") => Content::Anime,
        _ => Content::Auto,
    };
    let fixed = std::env::var_os("FLYHIGHSCALING_SMOKE_FIXED").is_some();
    Generation {
        content,
        rate: if std::env::var_os("FLYHIGHSCALING_SMOKE_WARP_ONLY").is_some() {
            OutputRate::Warp
        } else if fixed {
            OutputRate::Multiplier
        } else {
            OutputRate::Auto
        },
        factor: 2,
        ..Generation::default()
    }
}

#[test]
#[ignore = "requires an animated window on the interactive Windows desktop and the FlyHigh runtime"]
fn live_capture_presents_midpoints() {
    if std::env::var_os("FLYHIGHSCALING_SMOKE_LOG").is_some() {
        diagnostics::init();
    }
    let engine = crate::test_support::engine();
    let handle: isize = std::env::var("FLYHIGHSCALING_SMOKE_HWND")
        .unwrap()
        .parse()
        .unwrap();
    let mode = std::env::var("FLYHIGHSCALING_SMOKE_TARGET").unwrap_or_default();
    let target = if mode == "monitor" {
        let window = windows_capture::window::Window::from_raw_hwnd(handle as _);
        Target::Monitor(window.monitor().unwrap().as_raw_hmonitor() as isize)
    } else {
        Target::Window(handle)
    };
    println!("Output display: {} Hz", target.refresh_hz());
    let mut sources = vec![target];
    if matches!(mode.as_str(), "apps" | "dual-monitor") {
        let second: isize = std::env::var("FLYHIGHSCALING_SMOKE_SECOND_HWND")
            .unwrap()
            .parse()
            .unwrap();
        let executable = std::env::var("FLYHIGHSCALING_SMOKE_SELECTED_APP")
            .unwrap()
            .to_lowercase();
        let active =
            crate::capture::application_targets(&[crate::capture::AppRule::new(&executable, None)]);
        let other = Target::Window(second);
        assert!(
            active.contains_key(&target) && active.contains_key(&other),
            "Expected both displayed windows, got {:?}",
            active.keys()
        );
        if mode == "dual-monitor" {
            sources = vec![
                Target::Monitor(target.monitor().unwrap()),
                Target::Monitor(other.monitor().unwrap()),
            ];
        } else {
            sources.push(other);
        }
    }
    let preview = !matches!(
        mode.as_str(),
        "monitor" | "window-overlay" | "apps" | "dual-monitor"
    );
    let sessions: Vec<_> = sources
        .into_iter()
        .map(|target| {
            (
                target,
                Session::start(
                    target,
                    preview,
                    std::env::var_os("FLYHIGHSCALING_SMOKE_TEARING").is_some(),
                    Arc::new(AtomicBool::new(
                        std::env::var_os("FLYHIGHSCALING_SMOKE_HUD").is_some(),
                    )),
                    engine.clone(),
                    smoke_generation(),
                ),
            )
        })
        .collect();
    let started = Instant::now();
    let minimum = std::env::var("FLYHIGHSCALING_SMOKE_SECONDS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map_or(Duration::from_secs(5), Duration::from_secs);
    let deadline = started + minimum + Duration::from_secs(3);
    while Instant::now() < deadline {
        let mut have_frames = true;
        for (_, session) in &sessions {
            let state = session.shared.state.lock().unwrap();
            assert!(
                state.error.is_none(),
                "{}",
                state.error.as_deref().unwrap_or_default()
            );
            have_frames &= state.generated >= 3;
        }
        if have_frames && started.elapsed() >= minimum {
            if std::env::var_os("FLYHIGHSCALING_SMOKE_PACE").is_some() {
                let steady = sessions.iter().all(|(_, session)| {
                    let now = Instant::now();
                    let state = session.shared.state.lock().unwrap();
                    state.metrics.rendered.per_second(now) >= 56.0
                        && state.metrics.rendered.gaps(now).is_some_and(|(p95, max)| {
                            p95 < Duration::from_millis(21) && max < Duration::from_millis(27)
                        })
                });
                if !steady {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
            for (target, session) in &sessions {
                if std::env::var_os("FLYHIGHSCALING_SMOKE_HUD").is_some() {
                    use windows::{
                        Win32::{
                            Foundation::RECT,
                            UI::WindowsAndMessaging::{
                                FindWindowW, GetWindowRect, IsWindowVisible,
                            },
                        },
                        core::w,
                    };
                    let hud = unsafe { FindWindowW(None, w!("FlyHighScaling Debug")) }.unwrap();
                    let mut rect = RECT::default();
                    unsafe {
                        assert!(IsWindowVisible(hud).as_bool());
                        GetWindowRect(hud, &mut rect).unwrap();
                    }
                    let monitor = target.bounds().unwrap();
                    assert_eq!(rect.right, monitor.right - 12);
                    assert_eq!(rect.top, monitor.top + 10);
                }
                let (rates, times, cadence) = session.shared.diagnostics();
                if std::env::var_os("FLYHIGHSCALING_SMOKE_REPORT").is_some() {
                    println!("{}", session.shared.pacer_report().unwrap_or_default());
                }
                println!(
                    "{target:?}: {} | {rates} | {times} | {cadence}",
                    session.status()
                );
            }
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    for (target, session) in &sessions {
        let (rates, times, cadence) = session.shared.diagnostics();
        if std::env::var_os("FLYHIGHSCALING_SMOKE_REPORT").is_some() {
            eprintln!("{}", session.shared.pacer_report().unwrap_or_default());
        }
        eprintln!(
            "{target:?}: {} | {rates} | {times} | {cadence}",
            session.status()
        );
    }
    for (_, session) in &sessions {
        if let Some(frame) = &session.shared.state.lock().unwrap().latest {
            let w = frame.width as usize;
            let start = (frame.height as usize / 2) * w * 4;
            let pixels = frame.pixels.bytes().unwrap();
            let line = &pixels[start..start + w * 4];
            let green = line
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(_, b)| b[1] > 170 && b[0] < 60 && b[2] < 60)
                .map(|(x, _)| x)
                .collect::<Vec<_>>();
            eprintln!(
                "Fixture green pixels on the center row: {}, position: {:?}",
                green.len(),
                green.first()
            );
        }
    }
    panic!("Live interpolation timed out");
}

#[test]
#[ignore = "requires an isolated LOCALAPPDATA and a FlyHigh release folder"]
fn invalid_source_records_capture_error() {
    let home = std::env::var_os("FLYHIGHSCALING_SMOKE_LOG").unwrap();
    assert_eq!(std::env::var_os("LOCALAPPDATA").unwrap(), home);
    let engine = crate::test_support::engine();
    diagnostics::init();
    let _session = Session::start(
        Target::Window(0),
        false,
        false,
        Arc::default(),
        engine,
        Generation::default(),
    );
    let log = std::path::Path::new(&home).join("FlyHighScaling/logs/flyhighscaling.jsonl");
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|entry| {
                entry["event"] == "capture.start_failed"
                    && entry["level"] == "error"
                    && entry["session"].is_u64()
            })
        }) {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("Capture failure did not reach the diagnostic log");
}

#[test]
#[ignore = "requires the interactive Windows desktop, a GPU and the FlyHigh runtime"]
fn live_camera_warp_turns_presented_frames() {
    use crate::mouse::{ASSUME_CAPTURED, Motion, record};
    use windows::{
        Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SRCCOPY,
                StretchDIBits,
            },
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
            },
        },
        core::w,
    };
    const SIZE: (i32, i32) = (640, 360);
    const MARGIN: i32 = 600;
    let counts = |ms: f64| 900.0 * (1.0 - (ms / 300.0).cos()) + 60.0 * (ms / 37.0).sin();
    let engine = crate::test_support::engine();
    ASSUME_CAPTURED.store(true, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let start = Instant::now();

    let focal = f64::from(SIZE.0) / 2.0 / 53_f64.to_radians().tan();
    let columns: Arc<Vec<(f64, f64)>> = Arc::new(
        (0..SIZE.0)
            .map(|x| {
                let angle = ((f64::from(x) + 0.5 - f64::from(SIZE.0) / 2.0) / focal).atan();
                (focal * angle, angle.cos())
            })
            .collect(),
    );
    let width = SIZE.0 + 2 * MARGIN;
    let panorama = {
        let mut panorama = vec![0_u8; (width * SIZE.1 * 4) as usize];
        for y in 0..SIZE.1 {
            for x in 0..width {
                let (u, v) = (f64::from(x) * 0.043, f64::from(y) * 0.061);
                let color = [
                    128.0 + 50.0 * (0.6 * u - 1.9 * v).sin() + 45.0 * (2.9 * u + 0.3 * v).cos(),
                    128.0 + 70.0 * (1.7 * u).cos() * (0.9 * v).sin() + 30.0 * (3.1 * v + u).sin(),
                    128.0 + 60.0 * (u + 0.7 * v).sin() + 40.0 * (2.3 * u - 1.1 * v).cos(),
                ];
                for (channel, value) in color.into_iter().enumerate() {
                    panorama[((y * width + x) * 4) as usize + channel] =
                        value.clamp(0.0, 255.0) as u8;
                }
            }
        }
        Arc::new(panorama)
    };
    *super::WARP_SAMPLES.lock().unwrap() = Some(Vec::new());
    crate::present::SHOW_TO_CAPTURE.store(
        std::env::var_os("FLYHIGHSCALING_SMOKE_SCREEN").is_some(),
        Ordering::Relaxed,
    );
    let (window_tx, window_rx) = std::sync::mpsc::channel();
    let game = {
        let stop = stop.clone();
        let panorama = panorama.clone();
        let columns = columns.clone();
        thread::spawn(move || unsafe {
            let window = CreateWindowExW(
                WS_EX_TOPMOST,
                w!("Static"),
                w!("FlyHighScaling warp fixture"),
                WS_POPUP | WS_VISIBLE,
                200,
                150,
                SIZE.0,
                SIZE.1,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            window_tx.send(window.0 as isize).unwrap();
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: SIZE.0,
                    biHeight: -SIZE.1,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut message = MSG::default();
            let mut picture = vec![0_u8; (SIZE.0 * SIZE.1 * 4) as usize];
            while !stop.load(Ordering::Relaxed) {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let offset = counts(ms) * 0.5 - 450.0;
                for (x, &(column, scale)) in columns.iter().enumerate() {
                    let source = (f64::from(width / 2) + offset + column).round() as usize;
                    for y in 0..SIZE.1 as usize {
                        let middle = f64::from(SIZE.1) / 2.0;
                        let from = (middle + (y as f64 + 0.5 - middle) * scale) as usize;
                        let (p, q) = (
                            (from * width as usize + source) * 4,
                            (y * SIZE.0 as usize + x) * 4,
                        );
                        picture[q..q + 4].copy_from_slice(&panorama[p..p + 4]);
                    }
                }
                let dc = GetDC(Some(window));
                StretchDIBits(
                    dc,
                    0,
                    0,
                    SIZE.0,
                    SIZE.1,
                    0,
                    0,
                    SIZE.0,
                    SIZE.1,
                    Some(picture.as_ptr().cast()),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                ReleaseDC(Some(window), dc);
                thread::sleep(Duration::from_millis(15));
            }
            let _ = DestroyWindow(window);
        })
    };
    let handle = window_rx.recv().unwrap();

    let mouse = {
        let stop = stop.clone();
        thread::spawn(move || {
            let mut sent = 0.0;
            while !stop.load(Ordering::Relaxed) {
                let at = Instant::now();
                let due = counts(at.duration_since(start).as_secs_f64() * 1000.0).round();
                if due != sent {
                    record(Motion {
                        at,
                        dx: (due - sent) as i32,
                        dy: 0,
                    });
                    sent = due;
                }
                thread::sleep(Duration::from_millis(1));
            }
        })
    };

    let session = Session::start(
        Target::Window(handle),
        std::env::var_os("FLYHIGHSCALING_SMOKE_OVERLAY").is_none(),
        std::env::var_os("FLYHIGHSCALING_SMOKE_TEARING").is_some(),
        Arc::new(AtomicBool::new(false)),
        engine,
        Generation {
            camera_warp: true,
            ..smoke_generation()
        },
    );
    let seconds = std::env::var("FLYHIGHSCALING_SMOKE_SECONDS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(10);
    let screen = std::env::var_os("FLYHIGHSCALING_SMOKE_SCREEN").map(|_| {
        let monitor = Target::Window(handle).monitor().unwrap();
        let shared = Arc::new(super::Shared::default());
        let control = Target::Monitor(monitor).start(shared.clone()).unwrap();
        (shared, control, Target::Monitor(monitor).bounds().unwrap())
    });
    let mut screen_samples: Vec<Picture> = Vec::new();
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        thread::sleep(Duration::from_millis(97));
        if let Some((shared, _, _)) = &screen
            && start.elapsed() > Duration::from_secs(4)
            && screen_samples.len() < 30
            && let Some(frame) = shared.state.lock().unwrap().latest.clone()
            && screen_samples
                .last()
                .is_none_or(|last| last.sequence != frame.sequence)
        {
            screen_samples.push(frame);
        }
    }
    let report = {
        let lead = session.shared.warp_lead().as_secs_f64() * 1000.0;
        let now = Instant::now();
        let state = session.shared.state.lock().unwrap();
        assert!(state.error.is_none(), "{:?}", state.error);
        let m = &state.metrics;
        format!(
            "calibration {:?}\nwarped {:.0} fps of {:.0} drawn · warp {:.2} ms (lead {:.2}) · busy {} · generated {:.0} fps · gaps {:?} · age {:.1} ms · display {:.1} ms · camera {:.1} ms",
            m.calibration,
            m.warped.per_second(now),
            m.rendered.per_second(now),
            m.warp.ms(),
            lead,
            m.warp_missed,
            m.synthesized.per_second(now),
            m.rendered.gaps(now),
            m.age.ms(),
            m.display.ms(),
            m.camera.ms() + m.display.ms(),
        )
    };
    println!("{report}");
    if std::env::var_os("FLYHIGHSCALING_SMOKE_REPORT").is_some() {
        let _gpu = GENERATION.lock();
        let side = session.shared.side.lock().unwrap();
        if let Some(stream) = side.stream.as_ref() {
            println!("{}", stream.report());
        }
    }
    let samples = super::WARP_SAMPLES
        .lock()
        .unwrap()
        .take()
        .unwrap_or_default();
    let row = (SIZE.1 / 2) as usize;
    let (frame_width, pano_width) = (SIZE.0 as usize, width as usize);
    let locate = |line: &[u8]| -> f64 {
        let cost = |offset: i32| -> f64 {
            (120..520)
                .step_by(2)
                .map(|x: usize| {
                    let source =
                        (pano_width as f64 / 2.0 + f64::from(offset) + columns[x].0).round();
                    let p = (row * pano_width + source as usize) * 4;
                    (0..3)
                        .map(|c| {
                            (f64::from(line[x * 4 + c]) - f64::from(panorama[p + 2 - c])).abs()
                        })
                        .sum::<f64>()
                })
                .sum()
        };
        let costs: Vec<(i32, f64)> = (-MARGIN + 80..=MARGIN - 80).map(|o| (o, cost(o))).collect();
        let (index, &(best, _)) = costs
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.1.total_cmp(&b.1.1))
            .unwrap();
        if index > 0 && index + 1 < costs.len() {
            let (a, b, c) = (costs[index - 1].1, costs[index].1, costs[index + 1].1);
            let denominator = a - 2.0 * b + c;
            f64::from(best)
                + if denominator > 0.0 {
                    0.5 * (a - c) / denominator
                } else {
                    0.0
                }
        } else {
            f64::from(best)
        }
    };
    let course = |offset: f64, t: f64| -> Option<f64> {
        let at = |s: f64| counts(s) * 0.5 - 450.0 - offset;
        let mut found: Option<f64> = None;
        let mut s = t - 150.0;
        while s < t + 50.0 {
            let (a, b) = (at(s), at(s + 0.1));
            if a == 0.0 || a.signum() != b.signum() {
                let root = s + 0.1 * a / (a - b);
                if found.is_none_or(|best| (root - t).abs() < (best - t).abs()) {
                    found = Some(root);
                }
            }
            s += 0.1;
        }
        found
    };
    let fast = |t: f64| (counts(t + 0.5) - counts(t - 0.5)).abs() >= 1.5;
    let summary = |label: &str, mut behind: Vec<f64>| {
        if behind.is_empty() {
            return;
        }
        behind.sort_by(f64::total_cmp);
        if std::env::var_os("FLYHIGHSCALING_SMOKE_REPORT").is_some() {
            println!("{label}: {behind:.1?}");
        }
        let at = |q: f64| behind[((behind.len() - 1) as f64 * q) as usize];
        println!(
            "{label}: {} samples · median {:.1} ms · p10 {:.1} · p90 {:.1}",
            behind.len(),
            at(0.5),
            at(0.1),
            at(0.9)
        );
    };
    let mut behind = Vec::new();
    for (read, pixels) in &samples {
        let Ok(bytes) = pixels.bytes() else {
            continue;
        };
        let t_read = read.duration_since(start).as_secs_f64() * 1000.0;
        if !fast(t_read) || bytes.len() < frame_width * (row + 1) * 4 {
            continue;
        }
        let offset = locate(&bytes[row * frame_width * 4..(row + 1) * frame_width * 4]);
        if let Some(t) = course(offset, t_read) {
            behind.push(t_read - t);
        }
    }
    summary("camera behind the mouse at warp time", behind);
    if let Some((_, _, monitor)) = &screen
        && let Some(window) = Target::Window(handle).bounds()
    {
        let (x0, y0) = (
            (window.left - monitor.left) as usize,
            (window.top - monitor.top) as usize + row,
        );
        let mut behind = Vec::new();
        for frame in &screen_samples {
            let Ok(bytes) = frame.pixels.bytes() else {
                continue;
            };
            let t = frame.arrived.duration_since(start).as_secs_f64() * 1000.0;
            let stride = frame.width as usize * 4;
            let begin = y0 * stride + x0 * 4;
            if !fast(t) || bytes.len() < begin + frame_width * 4 {
                continue;
            }
            if let Some(shown) = course(locate(&bytes[begin..begin + frame_width * 4]), t) {
                behind.push(t - shown);
            }
        }
        summary("camera behind the mouse when composed", behind);
    }
    drop(screen);
    let (on, warped) = {
        let state = session.shared.state.lock().unwrap();
        (
            state.metrics.calibration.is_some_and(|c| c.on),
            state.metrics.warped.per_second(Instant::now()),
        )
    };
    drop(session);
    stop.store(true, Ordering::Relaxed);
    game.join().unwrap();
    mouse.join().unwrap();
    ASSUME_CAPTURED.store(false, Ordering::Relaxed);
    assert!(on, "the warp never calibrated");
    assert!(warped > 30.0, "only {warped:.0} warped frames a second");
}

#[test]
#[ignore = "covers a monitor with a moving bar for about fifteen seconds; needs a GPU and FlyHigh"]
fn pipeline_lag_on_screen() {
    use std::sync::Mutex;
    use windows::Win32::{
        Foundation::RECT,
        Graphics::{Direct3D11::*, Dxgi::Common::*, Dxgi::*},
        UI::WindowsAndMessaging::*,
    };
    use windows::core::{Interface, w};
    const STEP: i32 = 24;
    const BAR: (i32, i32) = (400, 440);
    let wanted = std::env::var("FLYHIGHSCALING_LAG_MONITOR").unwrap();
    let monitors = crate::capture::monitors().unwrap();
    let labels: Vec<_> = monitors.iter().map(|source| source.label.clone()).collect();
    let monitor = monitors
        .into_iter()
        .find(|source| source.label.contains(&wanted))
        .unwrap_or_else(|| panic!("no monitor labelled {wanted:?} among {labels:?}"))
        .target;
    let bounds = monitor.bounds().unwrap();
    let size = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    let bar_x = |n: usize| 200 + (n % 50) as i32 * STEP;
    let repeat = std::env::var_os("FLYHIGHSCALING_LAG_REPEAT").is_some();

    let presents: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let (window_tx, window_rx) = std::sync::mpsc::channel();
    let game = {
        let (presents, stop) = (presents.clone(), stop.clone());
        thread::spawn(move || unsafe {
            let window = CreateWindowExW(
                WS_EX_TOPMOST,
                w!("STATIC"),
                w!("FlyHighScaling lag game"),
                WS_POPUP | WS_VISIBLE,
                bounds.left,
                bounds.top,
                size.0,
                size.1,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            window_tx.send(window.0 as isize).unwrap();
            let (device, context) = crate::gpu_frames::hardware_device().unwrap();
            let context: ID3D11DeviceContext1 = context.cast().unwrap();
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let swapchain = factory
                .CreateSwapChainForHwnd(
                    &device,
                    window,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: size.0 as u32,
                        Height: size.1 as u32,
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
            let stripes: Vec<RECT> = (0..size.0 / 40)
                .map(|i| RECT {
                    left: i * 40,
                    top: 0,
                    right: i * 40 + 20,
                    bottom: size.1,
                })
                .collect();
            let mut message = MSG::default();
            let started = Instant::now();
            let mut next = started;
            let mut frames = 0;
            while !stop.load(Ordering::Acquire) {
                let n = if repeat {
                    (started.elapsed().as_micros() / 15_625) as usize
                } else {
                    frames
                };
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                let buffer: ID3D11Texture2D = swapchain.GetBuffer(0).unwrap();
                let mut target = None;
                device
                    .CreateRenderTargetView(&buffer, None, Some(&mut target))
                    .unwrap();
                let target = target.unwrap();
                context.ClearRenderTargetView(&target, &[0.15, 0.15, 0.15, 1.0]);
                context.ClearView(&target, &[0.35, 0.3, 0.3, 1.0], Some(&stripes));
                let bar = RECT {
                    left: bar_x(n),
                    top: BAR.0 - 100,
                    right: bar_x(n) + 60,
                    bottom: BAR.1 + 100,
                };
                context.ClearView(&target, &[1.0, 1.0, 1.0, 1.0], Some(&[bar]));
                swapchain
                    .Present(0, DXGI_PRESENT_ALLOW_TEARING)
                    .ok()
                    .unwrap();
                let now = Instant::now();
                let mut presents = presents.lock().unwrap();
                while presents.len() <= n {
                    presents.push(now);
                }
                drop(presents);
                frames += 1;
                next += Duration::from_micros(if repeat { 4_167 } else { 15_625 });
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            drop(swapchain);
            let _ = DestroyWindow(window);
        })
    };
    let handle = window_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(500));

    let watch = |seconds: u64| -> Vec<(Instant, i32)> {
        let Target::Monitor(raw) = monitor else {
            unreachable!()
        };
        let mut duplication = windows_capture::dxgi_duplication_api::DxgiDuplicationApi::new(
            windows_capture::monitor::Monitor::from_raw_hmonitor(raw as _),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(seconds);
        let mut seen = Vec::new();
        while Instant::now() < until {
            let Ok(mut frame) = duplication.acquire_next_frame(100) else {
                continue;
            };
            let arrived = Instant::now();
            let Ok(mut row) = frame.buffer_crop(0, BAR.0 as u32, size.0 as u32, BAR.0 as u32 + 1)
            else {
                continue;
            };
            let row = row.as_raw_buffer();
            if let Some(left) = row
                .chunks_exact(4)
                .position(|pixel| pixel[..3].iter().all(|&v| v > 200))
            {
                seen.push((arrived, left as i32));
            }
        }
        seen
    };
    let lags = |seen: &[(Instant, i32)]| -> (Vec<Duration>, Vec<Duration>) {
        let presents = presents.lock().unwrap();
        let (mut real, mut mid) = (Vec::new(), Vec::new());
        let mut last = None;
        for &(at, left) in seen {
            if last == Some(left) {
                continue;
            }
            last = Some(left);
            let offset = (left - 200).rem_euclid(STEP);
            let (k, is_mid) = match offset {
                0..=3 => ((left - 200 + 2).div_euclid(STEP), false),
                9..=15 => ((left - 200 + 12).div_euclid(STEP), true),
                _ => continue,
            };
            let Some(presented) = presents
                .iter()
                .enumerate()
                .rev()
                .find(|(n, p)| (*n % 50) as i32 == k && **p <= at)
                .map(|(_, p)| *p)
            else {
                continue;
            };
            let lag = at.saturating_duration_since(presented);
            if lag < Duration::from_millis(60) {
                if is_mid {
                    mid.push(lag)
                } else {
                    real.push(lag)
                }
            }
        }
        (real, mid)
    };
    let phases = |seen: &[(Instant, i32)], seconds: f64| -> String {
        let (mut real, mut half, mut other, mut last) = (0, 0, 0, None);
        for &(_, left) in seen {
            if last == Some(left) {
                continue;
            }
            last = Some(left);
            match (left - 200).rem_euclid(STEP) {
                0..=3 | 21..=23 => real += 1,
                9..=15 => half += 1,
                _ => other += 1,
            }
        }
        let per = |count: i32| f64::from(count) / seconds;
        let mut points: Vec<(f64, i64)> = Vec::new();
        let (mut halves, mut last_position) = (0_i64, None::<i64>);
        for &(at, left) in seen {
            let offset = (left - 200).rem_euclid(STEP);
            if !matches!(offset, 0..=3 | 21..=23 | 9..=15) {
                continue;
            }
            let position = i64::from((left - 200 + 3).div_euclid(STEP / 2)).rem_euclid(100);
            if let Some(last) = last_position {
                let step = (position - last).rem_euclid(100);
                if step == 0 {
                    continue;
                }
                halves += step;
            }
            last_position = Some(position);
            let ms = at.duration_since(seen[0].0).as_secs_f64() * 1000.0;
            points.push((ms, halves));
        }
        let mut off: Vec<f64> = points
            .iter()
            .map(|&(ms, halves)| ms - halves as f64 * 7.8125)
            .collect();
        off.sort_by(f64::total_cmp);
        let middle = off.get(off.len() / 2).copied().unwrap_or_default();
        let mut spread: Vec<f64> = off.iter().map(|o| (o - middle).abs()).collect();
        spread.sort_by(f64::total_cmp);
        let at = |share: f64| {
            spread
                .get(((spread.len().max(1) - 1) as f64 * share) as usize)
                .copied()
                .unwrap_or_default()
        };
        let long = points
            .windows(2)
            .filter(|pair| pair[1].0 - pair[0].0 >= 11.0)
            .count();
        format!(
            "new positions a second: on the game's grid {:.1}, half way {:.1}, elsewhere {:.1}; \
             off the game's timing p50 {:.1} / p90 {:.1} ms; gaps of 11 ms or more {:.1} a second",
            per(real),
            per(half),
            per(other),
            at(0.5),
            at(0.9),
            long as f64 / seconds
        )
    };
    let summary = |mut lags: Vec<Duration>| {
        lags.sort();
        if lags.is_empty() {
            return "none".to_owned();
        }
        let at = |q: f64| lags[((lags.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
        format!(
            "{} seen, p10 {:.1} / p50 {:.1} / p90 {:.1} ms",
            lags.len(),
            at(0.1),
            at(0.5),
            at(0.9)
        )
    };

    let seen = watch(4);
    let (direct, _) = lags(&seen);
    println!(
        "the game directly: {}; {}",
        summary(direct),
        phases(&seen, 4.0)
    );

    let engine = crate::test_support::engine();
    crate::resources::latest();
    let vram = || {
        thread::sleep(Duration::from_millis(600));
        crate::resources::latest().map_or(f64::NAN, |sample| sample.vram as f64 / 1e6)
    };
    crate::present::SHOW_TO_CAPTURE.store(true, Ordering::Relaxed);
    let tearing = std::env::var_os("FLYHIGHSCALING_SMOKE_TEARING").is_some();
    let session = Session::start(
        Target::Window(handle),
        false,
        tearing,
        Arc::new(AtomicBool::new(false)),
        engine,
        Generation {
            max_factor: 2,
            quality: crate::preferences::Quality::Fast,
            limit_to_display: false,
            static_frames: 16,
            even_pacing: std::env::var_os("FLYHIGHSCALING_LAG_UNEVEN").is_none(),
            spread: std::env::var("FLYHIGHSCALING_LAG_SPREAD")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            content: match std::env::var("FLYHIGHSCALING_LAG_CONTENT").as_deref() {
                Ok("video") => Content::Video,
                _ => Content::Game,
            },
            ..Generation::default()
        },
    );
    thread::sleep(Duration::from_secs(3));
    let seen = watch(6);
    let (real, mid) = lags(&seen);
    println!(
        "through FlyHighScaling (tearing {tearing}): real frames {}; in-betweens {}; {}",
        summary(real),
        summary(mid),
        phases(&seen, 6.0)
    );
    let line = session.shared.diagnostics();
    println!("{line:?}");
    println!("{}", session.shared.latency());
    println!(
        "process VRAM with the session: {:.0} MB; frame textures {} ({} for capture)",
        vram(),
        crate::gpu_frames::LIVE.load(Ordering::Relaxed),
        session.shared.frame_pool.len()
    );
    let root = crate::test_support::engine().root;
    let runtime = crate::framegen::Runtime::shared(&root, None).unwrap();
    let report: serde_json::Value = serde_json::from_str(&runtime.report()).unwrap();
    println!("FlyHigh memory: {}", report["memory"]);
    if let Some(report) = session.shared.pacer_report() {
        println!(
            "{}",
            crate::present::tests_pacer_summary(&report).unwrap_or_default()
        );
        let report: serde_json::Value = serde_json::from_str(&report).unwrap_or_default();
        println!("counters {}", report["counters"]);
    }
    drop(session);
    stop.store(true, Ordering::Release);
    game.join().unwrap();
}

#[test]
#[ignore = "requires the interactive Windows desktop, a GPU and the FlyHigh runtime"]
fn new_settings_rebuild_the_stream_in_the_running_session() {
    use windows::{
        Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SRCCOPY,
                StretchDIBits,
            },
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE,
                PeekMessageW, SM_CXSCREEN, SM_CYSCREEN, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
            },
        },
        core::w,
    };
    const SIZE: (i32, i32) = (480, 270);
    let engine = crate::test_support::engine();
    let (screen_w, screen_h) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            w!("STATIC"),
            w!("FlyHighScaling rebuild test"),
            WS_POPUP | WS_VISIBLE,
            screen_w - SIZE.0 - 40,
            screen_h - SIZE.1 - 80,
            SIZE.0,
            SIZE.1,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let start = Instant::now();
    let paint = || {
        let t = start.elapsed().as_secs_f32();
        let x = ((t % 1.) * (SIZE.0 as f32 - 60.)) as i32;
        let mut pixels = vec![0_u8; (SIZE.0 * SIZE.1 * 4) as usize];
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (row, column) = (i as i32 / SIZE.0, i as i32 % SIZE.0);
            let value = if (x..x + 60).contains(&column) {
                235
            } else {
                40 + ((row / 12 + column / 12) % 2 * 40) as u8
            };
            pixel[..3].fill(value);
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE.0,
                biHeight: -SIZE.1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = GetDC(Some(window));
            StretchDIBits(
                dc,
                0,
                0,
                SIZE.0,
                SIZE.1,
                0,
                0,
                SIZE.0,
                SIZE.1,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(Some(window), dc);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        thread::sleep(Duration::from_millis(16));
    };
    let generation = Generation {
        rate: OutputRate::Multiplier,
        factor: 2,
        ..Generation::default()
    };
    let session = Session::start(
        Target::Window(window.0 as isize),
        false,
        false,
        Arc::default(),
        engine,
        generation,
    );
    let generated = || session.shared.state.lock().unwrap().generated;
    let error = || session.shared.state.lock().unwrap().error.clone();
    let until = Instant::now() + Duration::from_secs(15);
    while generated() < 20 && Instant::now() < until {
        paint();
        assert_eq!(error(), None);
    }
    let before = generated();
    assert!(before >= 20, "no in-betweens before the change: {before}");
    let changed = Generation {
        quality: crate::preferences::Quality::Maximum,
        content: Content::Video,
        keep_static: false,
        ..generation
    };
    session.rebuild(changed);
    let after_change = Instant::now();
    while after_change.elapsed() < Duration::from_secs(4) {
        paint();
        assert_eq!(error(), None);
    }
    let after = generated();
    let now = session.shared.generation();
    unsafe {
        let _ = DestroyWindow(window);
    }
    println!(
        "in-betweens: {before} before the change, {} in the 4 s after; settings now {:?} / {:?}",
        after - before,
        now.quality,
        now.content
    );
    assert!(
        !session.shared.rebuild.load(Ordering::Acquire),
        "the worker never rebuilt"
    );
    assert_eq!(now.quality, crate::preferences::Quality::Maximum);
    assert!(
        after > before + 40,
        "in-betweens stopped after the change: {before} -> {after}"
    );
}

#[test]
#[ignore = "opens a full-screen window on the interactive desktop; needs the FlyHigh runtime"]
fn live_path_costs_at_1080p() {
    use windows::{
        Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SRCCOPY,
                StretchDIBits,
            },
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
            },
        },
        core::w,
    };
    const SIZE: (i32, i32) = (1920, 1080);
    let engine = crate::test_support::engine();
    let left: i32 = std::env::var("FLYHIGHSCALING_SMOKE_X")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            w!("STATIC"),
            w!("FlyHighScaling live path test"),
            WS_POPUP | WS_VISIBLE,
            left,
            0,
            SIZE.0,
            SIZE.1,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let start = Instant::now();
    let game_fps: f64 = std::env::var("FLYHIGHSCALING_SMOKE_FPS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60.);
    let frame_time = Duration::from_secs_f64(1. / game_fps);
    let mut pixels = vec![0_u8; (SIZE.0 * SIZE.1 * 4) as usize];
    let mut paint = |at: Instant| {
        let t = start.elapsed().as_secs_f32();
        let x = ((t % 1.) * (SIZE.0 as f32 - 120.)) as i32;
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (row, column) = (i as i32 / SIZE.0, i as i32 % SIZE.0);
            let value = if (x..x + 120).contains(&column) {
                235
            } else {
                40 + ((row / 24 + column / 24) % 2 * 40) as u8
            };
            pixel[..3].fill(value);
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE.0,
                biHeight: -SIZE.1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = GetDC(Some(window));
            StretchDIBits(
                dc,
                0,
                0,
                SIZE.0,
                SIZE.1,
                0,
                0,
                SIZE.0,
                SIZE.1,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(Some(window), dc);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        let next = at + frame_time;
        thread::sleep(next.saturating_duration_since(Instant::now()));
        next
    };
    let quality = match std::env::var("FLYHIGHSCALING_SMOKE_QUALITY").as_deref() {
        Ok("fast") => crate::preferences::Quality::Fast,
        Ok("normal") => crate::preferences::Quality::Normal,
        _ => crate::preferences::Quality::Maximum,
    };
    let seconds: u64 = std::env::var("FLYHIGHSCALING_SMOKE_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6);
    let uncapped = std::env::var_os("FLYHIGHSCALING_SMOKE_UNCAPPED").is_some();
    crate::present::set_uncapped(uncapped);
    let factor = std::env::var("FLYHIGHSCALING_SMOKE_FACTOR")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6);
    let spread = std::env::var("FLYHIGHSCALING_SMOKE_SPREAD")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let generation = Generation {
        rate: OutputRate::Multiplier,
        factor,
        spread,
        gpu_priority: match std::env::var("FLYHIGHSCALING_SMOKE_PRIORITY").as_deref() {
            Ok("normal") => crate::preferences::GpuPriority::Normal,
            _ => crate::preferences::GpuPriority::Realtime,
        },
        quality,
        content: if std::env::var("FLYHIGHSCALING_SMOKE_CONTENT").as_deref() == Ok("video") {
            Content::Video
        } else {
            Content::Game
        },
        limit_to_display: !uncapped,
        render_scale: std::env::var("FLYHIGHSCALING_SMOKE_SCALE")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(100),
        ..Generation::default()
    };
    let session = Session::start(
        Target::Window(window.0 as isize),
        false,
        true,
        Arc::default(),
        engine,
        generation,
    );
    let error = || session.shared.state.lock().unwrap().error.clone();
    let mut at = Instant::now();
    let until = at + Duration::from_secs(seconds);
    let mut report = None;
    let cpu = || unsafe {
        use windows::Win32::{
            Foundation::FILETIME,
            System::Threading::{
                GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
            },
        };
        let ticks =
            |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        let (mut a, mut b, mut kernel, mut user) = Default::default();
        GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user).unwrap();
        let process = ticks(kernel) + ticks(user);
        GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut kernel, &mut user).unwrap();
        (process, ticks(kernel) + ticks(user))
    };
    crate::resources::latest();
    let settled = Instant::now() + Duration::from_secs(4);
    let (mut cpu_from, mut wall_from) = (None, settled);
    let mut samples: Vec<crate::resources::Sample> = Vec::new();
    let mut switched = false;
    let (mut rebuilt, mut next_rebuild) = (0, Instant::now() + Duration::from_secs(3));
    let mut next_sample = settled;
    while at < until {
        at = paint(at);
        assert_eq!(error(), None);
        if until.saturating_duration_since(at) < Duration::from_millis(100) && report.is_none() {
            report = session.shared.pacer_report();
        }
        let now = Instant::now();
        if let Ok(percent) = std::env::var("FLYHIGHSCALING_SMOKE_SWITCH")
            && !switched
            && until.saturating_duration_since(now) < Duration::from_secs(seconds / 2)
        {
            let before: Vec<_> = samples.iter().map(|s| s.vram / 1_048_576).collect();
            println!("video memory before the switch: {before:?} MB");
            crate::gpu_cost::set_auto_scale(percent.parse().unwrap());
            samples.clear();
            switched = true;
        }
        if let Some(rebuilds) = std::env::var("FLYHIGHSCALING_SMOKE_REBUILDS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            && rebuilt < rebuilds
            && now >= next_rebuild
        {
            rebuilt += 1;
            let quality = if rebuilt % 2 == 1 {
                crate::preferences::Quality::Fast
            } else {
                crate::preferences::Quality::Normal
            };
            session.rebuild(Generation {
                quality,
                ..generation
            });
            let (ours, all) = crate::resources::latest()
                .map_or((0, 0), |s| (s.vram / 1_048_576, s.vram_all / 1_048_576));
            println!("rebuild {rebuilt} ({quality:?}): ours {ours} MB, the GPU's {all} MB");
            next_rebuild = now + Duration::from_secs(seconds) / (rebuilds + 1);
        }
        if now >= settled && cpu_from.is_none() {
            (cpu_from, wall_from) = (Some(cpu()), now);
        }
        if now >= next_sample {
            samples.extend(crate::resources::latest());
            next_sample = now + Duration::from_secs(1);
        }
    }
    let (fps, timings, gaps) = session.shared.diagnostics();
    let latency = session.shared.latency();
    let after: Vec<_> = samples.iter().map(|s| s.vram / 1_048_576).collect();
    println!("video memory: {after:?} MB");
    let (outputs, no_import) = {
        let side = session.shared.side.lock().unwrap();
        (
            side.outputs.as_ref().map(|outputs| outputs.len()),
            side.no_import,
        )
    };
    println!(
        "textures: capture {}, outputs {outputs:?}, all {}; imports {}, through memory {}",
        session.shared.frame_pool.len(),
        crate::gpu_frames::LIVE.load(std::sync::atomic::Ordering::Relaxed),
        if no_import { "failed" } else { "ok" },
        session.shared.through_memory.load(Ordering::Relaxed),
    );
    if let Some((process_from, painter_from)) = cpu_from {
        let (process, painter) = cpu();
        let wall = wall_from.elapsed().as_secs_f64();
        let ours = (process - process_from).saturating_sub(painter - painter_from) as f64 / 1e7;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let mean = |pick: fn(&crate::resources::Sample) -> f64| {
            samples.iter().map(pick).sum::<f64>() / samples.len().max(1) as f64
        };
        println!(
            "CPU {:.0}% of a core ({:.1}% of all {cores:.0}) · GPU ours {:.0}%, all {:.0}% · VRAM ours {:.0} MB ({} samples)",
            ours / wall * 100.,
            ours / wall / cores * 100.,
            mean(|s| f64::from(s.gpu)) * 100.,
            mean(|s| f64::from(s.gpu_all)) * 100.,
            mean(|s| s.vram as f64) / 1_048_576.,
            samples.len()
        );
    }
    unsafe {
        let _ = DestroyWindow(window);
    }
    println!("{quality:?}: {fps}");
    println!("{timings}");
    println!("{gaps}");
    println!("{latency}");
    println!(
        "{}",
        report
            .as_deref()
            .and_then(crate::present::tests_pacer_summary)
            .unwrap_or_default()
    );
}

struct SmallWindow {
    window: windows::Win32::Foundation::HWND,
    size: (i32, i32),
}

impl SmallWindow {
    fn aside(size: (i32, i32)) -> Self {
        use windows::Win32::{
            Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow},
            UI::WindowsAndMessaging::GetForegroundWindow,
        };
        let front = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
        let monitors = crate::capture::monitors().unwrap();
        let source = monitors
            .iter()
            .find(|source| source.target != Target::Monitor(front.0 as isize))
            .unwrap_or(&monitors[0]);
        let bounds = source.target.bounds().unwrap();
        Self::new((bounds.right - size.0, bounds.bottom - size.1 - 60), size)
    }

    fn new(at: (i32, i32), size: (i32, i32)) -> Self {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_TOPMOST, WS_POPUP,
            },
            core::w,
        };
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST,
                w!("STATIC"),
                w!("FlyHighScaling test"),
                WS_POPUP,
                at.0,
                at.1,
                size.0,
                size.1,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
        Self { window, size }
    }

    fn paint(&self, pixels: &[u8]) {
        use windows::Win32::{
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SRCCOPY,
                StretchDIBits,
            },
            UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW},
        };
        let (width, height) = self.size;
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = GetDC(Some(self.window));
            StretchDIBits(
                dc,
                0,
                0,
                width,
                height,
                0,
                0,
                width,
                height,
                Some(pixels.as_ptr().cast()),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(Some(self.window), dc);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for SmallWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.window);
        }
    }
}

#[test]
#[ignore = "shows a small window for 25 seconds; needs a GPU and the FlyHigh runtime"]
fn the_crosshair_of_a_captured_game_is_found() {
    const SIZE: (i32, i32) = (640, 540);
    let window = SmallWindow::aside(SIZE);
    let on_cross = |x: i32, y: i32| {
        let (dx, dy) = ((x - SIZE.0 / 2).abs(), (y - SIZE.1 / 2).abs());
        (dx <= 1 && (4..=9).contains(&dy)) || (dy <= 1 && (4..=9).contains(&dx))
    };
    let picture = |frame: i32, cross: bool| -> Vec<u8> {
        (0..SIZE.0 * SIZE.1)
            .flat_map(|at| {
                let (x, y) = (at % SIZE.0, at / SIZE.0);
                if cross && on_cross(x, y) {
                    return [60, 255, 0, 255];
                }
                let (x, y) = ((x + frame * 7) / 8, (y + frame * 3) / 8);
                let value = ((x * 73 + y * 151) % 200) as u8 / 2 + 60;
                [value, value, value, 255]
            })
            .collect()
    };
    let generation = Generation {
        protect_crosshair: true,
        ..Generation::default()
    };
    let session = Session::start(
        Target::Window(window.window.0 as isize),
        false,
        false,
        Arc::default(),
        crate::test_support::engine(),
        generation,
    );
    let mut found = Vec::new();
    let mut play = |cross: bool, frames: std::ops::Range<i32>| {
        let start = Instant::now();
        for (n, frame) in frames.enumerate() {
            window.paint(&picture(frame, cross));
            let shape = session.shared.crosshair.lock().unwrap().clone();
            if found.last() != Some(&shape) {
                let what = shape.as_ref().map(|shape| shape.describe());
                println!("frame {frame}: {what:?}");
                found.push(shape);
            }
            let next = start + Duration::from_secs_f64((n + 1) as f64 / 30.);
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    };
    play(true, 0..120);
    session.rebuild(Generation {
        quality: crate::preferences::Quality::Fast,
        ..generation
    });
    play(true, 120..165);
    play(false, 165..705);
    let generated = session.shared.hud_metrics().generated;
    let waits = (session.shared.crosshair_changed).load(Ordering::Relaxed);
    let error = session.shared.state.lock().unwrap().error.clone();
    drop(session);
    assert_eq!(error, None);
    assert!(generated > 20., "{generated:.0} in-betweens a second");
    assert!(!waits, "the stream did not take the last crosshair");
    let [None, Some(cross), .., Some(none)] = &found[..] else {
        panic!("{} crosshairs", found.len());
    };
    let expected: Vec<u8> = (0..SIZE.0 * SIZE.1)
        .map(|at| u8::from(on_cross(at % SIZE.0, at / SIZE.0)) * 255)
        .collect();
    assert!(cross.mask() == expected, "{}", cross.describe());
    assert!(none.mask().iter().all(|&pixel| pixel == 0));
}

#[test]
#[ignore = "shows two small windows for twelve seconds; needs a GPU and the FlyHigh runtime"]
fn an_animation_beside_the_game_is_not_its_frame() {
    use windows::Win32::{
        Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow},
        UI::WindowsAndMessaging::GetForegroundWindow,
    };
    const GAME: (i32, i32) = (960, 540);
    const STRIP: (i32, i32) = (960, 60);
    let front = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
    let monitors = crate::capture::monitors().unwrap();
    let source = monitors
        .iter()
        .find(|source| source.target != Target::Monitor(front.0 as isize))
        .unwrap_or(&monitors[0]);
    let bounds = source.target.bounds().unwrap();
    println!("{}, {} Hz", source.label, source.target.refresh_hz());
    let window = |size: (i32, i32), above: i32| {
        let at = (bounds.right - size.0, bounds.bottom - size.1 - above);
        SmallWindow::new(at, size)
    };
    let windows = [window(GAME, 120), window(STRIP, 60)];
    let pictures = |size: (i32, i32)| -> Vec<Vec<u8>> {
        (0..8)
            .map(|frame| {
                (0..size.0 * size.1)
                    .flat_map(|at| {
                        let (x, y) = ((at % size.0) / 8 + frame, (at / size.0) / 8);
                        let value = ((x * 73 + y * 151) % 200) as u8 / 6 + 80;
                        [value, value, value, 255]
                    })
                    .collect()
            })
            .collect()
    };
    let (game, strip) = (pictures(GAME), pictures(STRIP));
    let session = Session::start(
        source.target,
        false,
        false,
        Arc::default(),
        crate::test_support::engine(),
        Generation::default(),
    );
    let start = Instant::now();
    let mut seconds = Vec::new();
    for n in 0..1440_usize {
        if n % 4 == 0 {
            windows[0].paint(&game[n / 4 % 8]);
        }
        windows[1].paint(&strip[n % 8]);
        if n % 120 == 119 {
            let hud = session.shared.hud_metrics();
            let zones = session.shared.zones.as_ref().unwrap().report();
            let zones: Vec<_> = zones
                .iter()
                .flat_map(|report| &report.zones)
                .map(|zone| (zone.rect, zone.changes_hz.round()))
                .collect();
            println!(
                "{:4.1} s: captured {:.0}, frames {:.0}, generated {:.0}, shown {:.0}; {}; zones {zones:?}",
                start.elapsed().as_secs_f64(),
                hud.input,
                hud.unique,
                hud.generated,
                hud.drawn,
                hud.status,
            );
            println!(
                "        {}",
                session
                    .shared
                    .pacer_report()
                    .as_deref()
                    .and_then(crate::present::tests_pacer_summary)
                    .unwrap_or_default(),
            );
            seconds.push(hud.unique);
        }
        let next = start + Duration::from_secs_f64((n + 1) as f64 / 120.);
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let error = session.shared.state.lock().unwrap().error.clone();
    drop(session);
    assert_eq!(error, None);
    let settled = &seconds[seconds.len() - 5..];
    let frames = settled.iter().sum::<f64>() / settled.len() as f64;
    assert!(
        (27. ..=35.).contains(&frames),
        "{frames:.1} frames a second"
    );
}

#[test]
#[ignore = "shows a small window for 20 seconds; needs a GPU and the FlyHigh runtime"]
fn a_session_is_recorded() {
    const SIZE: (i32, i32) = (640, 360);
    let into = std::env::var_os("FLYHIGHSCALING_TEST_RECORDING").expect("a folder");
    diagnostics::init();
    crate::resources::start();
    let window = SmallWindow::aside(SIZE);
    crate::recording::set(true);
    let session = Session::start(
        Target::Window(window.window.0 as isize),
        false,
        false,
        Arc::default(),
        crate::test_support::engine(),
        Generation::default(),
    );
    crate::recording::set(false);
    let started = Instant::now();
    let mut at = started;
    for frame in 0..1_080 {
        let pixels: Vec<u8> = (0..SIZE.0 * SIZE.1)
            .flat_map(|at| {
                let (x, y) = ((at % SIZE.0 + frame * 4) / 8, (at / SIZE.0 + frame) / 8);
                let value = ((x * 73 + y * 151) % 200) as u8 / 2 + 60;
                [value, value, value, 255]
            })
            .collect();
        window.paint(&pixels);
        at += Duration::from_secs_f64(1. / 60.);
        if frame % 180 == 179 {
            at += Duration::from_millis(150);
        }
        thread::sleep(at.saturating_duration_since(Instant::now()));
    }
    let recorded = session.shared.hud_metrics().recorded.unwrap();
    assert!(recorded > started.elapsed() - Duration::from_secs(1));
    drop(session);
    while !crate::recording::news() {
        assert!(started.elapsed() < Duration::from_secs(40), "no file");
        thread::sleep(Duration::from_millis(50));
    }
    let saved = crate::recording::newest().unwrap();
    let kept = std::path::Path::new(&into).join(saved.file_name().unwrap());
    std::fs::copy(&saved, &kept).unwrap();
    std::fs::remove_file(&saved).unwrap();
    println!("{}", kept.display());
}

#[test]
fn a_new_stream_is_fed_no_mouse_motion_from_before_it() {
    fn hub(after: u64) -> (Vec<crate::mouse::Motion>, u64) {
        let motion = [(1, 5), (2, -3), (3, 8)]
            .into_iter()
            .filter(|&(sequence, _)| sequence > after)
            .map(|(_, dx)| crate::mouse::Motion {
                at: Instant::now(),
                dx,
                dy: 0,
            })
            .collect();
        (motion, 3)
    }
    let mut fresh = None;
    assert!(read_mouse(&mut fresh, hub).is_empty());
    assert_eq!(fresh, Some(3));
    let mut fed = Some(1);
    let motion = read_mouse(&mut fed, hub);
    assert_eq!(motion.iter().map(|m| m.dx).collect::<Vec<_>>(), [-3, 8]);
    assert_eq!(fed, Some(3));
}

#[test]
fn a_stream_starts_with_the_textures_of_its_highest_factor() {
    let generation = |rate, max_factor, camera_warp| {
        Generation {
            rate,
            max_factor,
            factor: 2,
            camera_warp,
            ..Generation::default()
        }
        .for_session()
    };
    assert_eq!(
        outputs_at_start(&generation(OutputRate::Auto, 8, false)),
        12
    );
    assert_eq!(outputs_at_start(&generation(OutputRate::Auto, 8, true)), 14);
    assert_eq!(
        outputs_at_start(&generation(OutputRate::Multiplier, 2, false)),
        6
    );
    assert_eq!(outputs_at_start(&generation(OutputRate::Warp, 8, false)), 2);
}

#[test]
fn one_session_wanting_realtime_keeps_the_process_realtime() {
    assert_eq!(process_gpu_priority(&[]), None);
    assert_eq!(process_gpu_priority(&[(1, false)]), Some(false));
    assert_eq!(process_gpu_priority(&[(1, false), (2, true)]), Some(true));
    assert_eq!(process_gpu_priority(&[(2, true), (1, false)]), Some(true));
}

#[test]
fn the_first_error_of_a_batch_is_the_one_kept() {
    let mut failed = None;
    assert_eq!(keep_first_error(&mut failed, Ok(3)), Some(3));
    assert!(failed.is_none());
    assert_eq!(
        keep_first_error::<u32>(&mut failed, Err(anyhow::anyhow!("first"))),
        None
    );
    assert_eq!(
        keep_first_error::<u32>(&mut failed, Err(anyhow::anyhow!("second"))),
        None
    );
    assert_eq!(keep_first_error(&mut failed, Ok(4)), Some(4));
    assert_eq!(failed.unwrap().to_string(), "first");
}

#[test]
fn even_pacing_takes_a_game_s_capture_times_as_arrivals() {
    let even = Generation {
        even_pacing: true,
        ..Generation::default()
    };
    let paced = |generation: &Generation, content| {
        let options = pacer_options(
            PacerOptions::default(),
            generation,
            content,
            Polling::default(),
        );
        (options.uneven_source, options.timestamps)
    };
    assert_eq!(paced(&even, Content::Game), (1, 1));
    assert_eq!(paced(&even, Content::Video), (0, 0));
    assert_eq!(paced(&Generation::default(), Content::Game), (0, 0));
}

#[test]
fn frames_go_out_early_only_while_the_display_has_refreshes_to_spare() {
    let auto = |max_factor| Generation {
        max_factor,
        ..Generation::default()
    };
    let room =
        |generation: &Generation, source| whole_factor(generation, source, 240., false, None);
    for source in [45., 60., 74., 90., 100.] {
        assert_eq!(room(&auto(2), source), Some(2), "{source}");
    }
    for source in [140., 150., 200.] {
        assert_eq!(room(&auto(2), source), Some(1), "{source}");
    }
    for source in [115., 120., 125., 230.] {
        assert_eq!(room(&auto(2), source), None, "{source}");
    }
    assert_eq!(room(&auto(8), 60.), Some(3));
    assert_eq!(room(&auto(8), 95.), Some(2));
    let fixed = |factor| Generation {
        rate: OutputRate::Multiplier,
        factor,
        ..Generation::default()
    };
    assert_eq!(room(&fixed(3), 60.), Some(3));
    assert_eq!(room(&fixed(4), 60.), None);
    assert_eq!(whole_factor(&auto(2), 104., 240., false, None), None);
    assert_eq!(whole_factor(&auto(2), 104., 240., false, Some(2)), Some(2));
    for rate in [OutputRate::Display, OutputRate::Fps, OutputRate::Warp] {
        let generation = Generation {
            rate,
            ..Generation::default()
        };
        assert_eq!(room(&generation, 30.), None);
    }
}

#[test]
fn past_composition_the_factor_is_whole_and_does_not_flicker() {
    let auto = |max_factor| Generation {
        max_factor,
        ..Generation::default()
    };
    let direct = |max, source, held| whole_factor(&auto(max), source, 240., true, held);
    assert_eq!(direct(4, 60., None), Some(4));
    assert_eq!(direct(4, 96., None), Some(2));
    assert_eq!(direct(2, 60., None), Some(2));
    assert_eq!(direct(4, 83., Some(2)), Some(2));
    assert_eq!(direct(4, 79., Some(2)), Some(3));
    assert_eq!(direct(4, 85., Some(3)), Some(3));
    assert_eq!(direct(4, 90., Some(3)), Some(2));
}

#[test]
fn polling_carries_its_gap_and_a_steady_factor_to_the_pacer() {
    let given = |polling| {
        let options = pacer_options(
            PacerOptions::default(),
            &Generation::default(),
            Content::Game,
            polling,
        );
        (options.mode, options.min_present_interval_ms)
    };
    let polling = |gap: Option<u64>, steady| Polling {
        gap: gap.map(Duration::from_micros),
        steady,
    };
    for state in [
        polling(None, 0),
        polling(None, 4),
        polling(Some(0), 0),
        polling(Some(3333), 0),
        polling(Some(3333), 2),
    ] {
        assert_eq!(Polling::unpack(state.pack()), state);
    }
    assert_eq!(given(polling(None, 0)), (0, 0.));
    assert_eq!(given(polling(None, 1)), (0, 0.));
    assert_eq!(given(polling(None, 3)), (1, 0.));
    assert_eq!(given(polling(Some(3333), 0)), (0, 3.333));
    assert_eq!(given(polling(Some(3333), 2)), (1, 3.333));
}

#[test]
fn a_game_starts_with_a_short_delay_and_light_cost_guesses() {
    let given = |content| {
        let mut defaults = PacerOptions::default();
        defaults.delay_floor_ms = 60.;
        defaults.pair_cost_seed_ms = 4.;
        defaults.mid_cost_seed_ms = 10.;
        let options = pacer_options(
            defaults,
            &Generation::default(),
            content,
            Polling::default(),
        );
        (
            options.delay_floor_ms,
            options.pair_cost_seed_ms,
            options.mid_cost_seed_ms,
        )
    };
    assert_eq!(given(Content::Game), (10., 2., 1.));
    assert_eq!(given(Content::Video), (60., 4., 10.));
}

#[test]
fn auto_spread_is_nearly_even_at_a_steady_factor_and_a_chosen_one_stays() {
    let spread = |chosen, steady| {
        let generation = Generation {
            spread: chosen,
            ..Generation::default()
        };
        let polling = Polling {
            gap: Some(Duration::from_millis(3)),
            steady,
        };
        pacer_options(PacerOptions::default(), &generation, Content::Game, polling).spread
    };
    assert_eq!((spread(0, 4), spread(0, 0)), (0.85, 0.5));
    assert_eq!((spread(50, 4), spread(50, 0)), (0.5, 0.5));
}

#[test]
fn a_fixed_factor_keeps_to_the_display_when_capped() {
    let fixed = |limit_to_display| Generation {
        rate: OutputRate::Multiplier,
        factor: 4,
        limit_to_display,
        ..Generation::default()
    };
    let direct = |cap, source, held| whole_factor(&fixed(cap), source, 240., true, held);
    assert_eq!(direct(true, 60., None), Some(4));
    assert_eq!(direct(true, 80., Some(4)), Some(3));
    assert_eq!(direct(true, 90., None), Some(2));
    assert_eq!(direct(false, 90., None), Some(4));
    let polling = Polling {
        gap: None,
        steady: 2,
    };
    let options = pacer_options(
        PacerOptions::default(),
        &fixed(true),
        Content::Game,
        polling,
    );
    assert_eq!((options.mode, options.factor), (1, 2));
}

#[test]
fn auto_leaves_the_compositor_room_instead_of_filling_the_display() {
    let auto = Generation {
        max_factor: 4,
        ..Generation::default()
    };
    let composed = |source, held| whole_factor(&auto, source, 240., false, held);
    assert_eq!(composed(60., None), Some(3));
    assert_eq!(composed(60., Some(4)), Some(3));
    assert_eq!(composed(75., Some(2)), Some(2));
    assert_eq!(composed(75., Some(3)), Some(3));
    assert_eq!(composed(130., None), None);
}

#[test]
fn only_a_browser_with_video_only_on_and_content_on_auto_follows_its_video() {
    let follows = |shows_pages, video_only, content| {
        let shared = super::Shared {
            shows_pages: AtomicBool::new(shows_pages),
            generation: Mutex::new(Generation {
                video_only,
                content,
                ..Generation::default()
            }),
            ..super::Shared::default()
        };
        let whole = shared.video_view(Instant::now()) == crate::video_area::View::default();
        assert_eq!(whole, !shared.follows_video());
        shared.follows_video()
    };
    for content in [Content::Auto, Content::Video, Content::Anime] {
        assert!(follows(true, true, content));
        assert!(!follows(true, false, content));
        assert!(!follows(false, true, content));
    }
    assert!(!follows(true, true, Content::Game));
}

#[test]
fn only_a_preview_is_closed_by_the_user() {
    for preview in [true, false] {
        let shared = super::Shared {
            preview,
            ..super::Shared::default()
        };
        assert!(!shared.preview_closed.load(Ordering::Acquire));
        shared.preview_closed();
        assert_eq!(shared.preview_closed.load(Ordering::Acquire), preview);
    }
}

#[test]
fn motion_counts_a_picture_for_as_long_as_it_stays() {
    let start = Instant::now();
    // pictures that stay for so many refreshes, sent to a display up to a millisecond early or late
    let motion = |hz: u32, stays: &mut dyn FnMut(usize) -> u32, display: bool| {
        let mut rate = super::Rate::default();
        let (mut at, mut n, mut now) = (0, 0, start);
        while f64::from(at) < 2.0 * f64::from(hz) {
            let jitter = [0.0, 0.9, -0.8, 0.4, -0.3][n % 5] / 1000.0;
            now = start + Duration::from_secs_f64(0.01 + f64::from(at) / f64::from(hz) + jitter);
            rate.record(now);
            at += stays(n);
            n += 1;
        }
        let motion = rate.motion(now, display.then_some(hz)).unwrap();
        (
            motion.fps.round() as u32,
            (motion.longest_ms * 10.0).round() / 10.0,
        )
    };
    assert_eq!(motion(120, &mut |_| 1, true), (120, 8.3));
    assert_eq!(motion(144, &mut |_| 1, true), (144, 6.9));
    // 120 a second on 144 Hz: every fifth one stays twice as long
    let fifth = |n: usize| if n % 5 == 4 { 2 } else { 1 };
    assert_eq!(motion(144, &mut |n| fifth(n), true), (108, 13.9));
    // one frame of a 30 fps video is missing: 118 on average
    let (fps, longest) = motion(120, &mut |n| if n == 100 { 5 } else { 1 }, true);
    assert_eq!((fps, longest), (111, 41.7));
    // a display that shows parts of pictures: as they were sent
    let (fps, _) = motion(120, &mut |_| 1, false);
    assert!((116..120).contains(&fps), "{fps}");
}

#[test]
fn motion_sees_a_picture_that_stands_still_now() {
    let start = Instant::now();
    let mut rate = super::Rate::default();
    assert_eq!(rate.motion(start, Some(120)), None);
    for n in 0..120 {
        rate.record(start + Duration::from_secs_f64(f64::from(n) / 120.0));
    }
    let last = start + Duration::from_secs_f64(119.0 / 120.0);
    let still = |ms| {
        rate.motion(last + Duration::from_millis(ms), Some(120))
            .unwrap()
    };
    assert_eq!(still(5).longest_ms.round(), 8.0);
    assert_eq!(still(300).longest_ms.round(), 300.0);
    assert!(still(300).fps < 20.0);
    // two in one refresh: the first was never seen
    let mut rate = super::Rate::default();
    for n in 0..60 {
        let at = start + Duration::from_secs_f64(f64::from(n) / 60.0);
        rate.record(at);
        rate.record(at + Duration::from_millis(2));
    }
    let motion = rate
        .motion(start + Duration::from_secs(1), Some(60))
        .unwrap();
    assert_eq!(motion.fps.round(), 60.0);
}
