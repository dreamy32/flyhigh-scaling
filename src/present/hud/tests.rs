use super::*;
use crate::zones::{GridRect, Zone};
use std::{
    io::Write,
    time::{Duration, Instant},
};

const PACER: &str = r#"{"display": {"display_hz": 240.0}, "source_hz": 60.0, "factor": 4,
    "delay_ms": 24.4, "late_avg_ms": 4.6, "late_tail_ms": 5.3, "pair_cost_ms": 4.8,
    "mid_cost_ms": 2.5, "present_cost_ms": 0.1, "queued": 4,
    "counters": {"drops": 0, "superseded": 40, "late_fallbacks": 1, "late_waits": 26}}"#;

fn drawn(pixels: &[u8], width: usize, scale: f32, (top, bottom): (i32, i32)) -> usize {
    let row = |y: i32| (y as f32 * scale) as usize * width * 4;
    pixels[row(top)..row(bottom)]
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3].iter().any(|&c| c > 110))
        .count()
}

#[test]
fn hud_paints_before_the_first_generated_frame() -> Result<()> {
    let shared = Shared::default();
    shared.capture_arrival(Instant::now());
    let stats = shared.hud_metrics();
    assert!(stats.extent.is_none());
    let hud = Hud {
        hz: 240,
        scale: 1.,
        shade: 0.,
        backing: 0.,
        full: true,
        numbers: None,
        uncapped: false,
        stats,
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: None,
        covered_by: None,
        zones: Some(ZonePanel {
            report: None,
            ring_drops: 0,
            worker_drops: 0,
            missing_pts: 0,
        }),
    };
    let width = FULL_WIDTH as usize;
    let pixels = paint_offscreen(
        &hud,
        width,
        height(&hud.stats, hud.zones.as_ref(), hud.full) as usize,
    )?;
    assert!(drawn(&pixels, width, 1., (PAD, PAD + TITLE)) > 25);
    let last = pixels.len() - 4;
    assert_eq!(&pixels[last..], &[0, 0, 0, 0]);
    Ok(())
}

#[test]
fn hud_paints_each_line_into_an_offscreen_bitmap() -> Result<()> {
    let mut first = Zone::default();
    first.rect = GridRect {
        left: 1,
        top: 2,
        right: 21,
        bottom: 16,
    };
    first.changes_hz = 59.8;
    let mut second = Zone::default();
    second.rect = GridRect {
        left: 22,
        top: 2,
        right: 31,
        bottom: 8,
    };
    second.changes_hz = 24.;
    let hud = Hud {
        hz: 240,
        scale: 1.5,
        shade: 0.,
        backing: 0.,
        full: true,
        numbers: None,
        uncapped: false,
        own: Some(Sample {
            gpu: 0.23,
            vram: 610_000_000,
            gpu_all: 0.97,
            vram_all: 2_400_000_000,
        }),
        pacer: serde_json::from_str(PACER).ok(),
        way: Way {
            mode: Some(1),
            tearing: true,
            gdi: false,
        },
        overloaded: Some(0.98),
        covered_by: None,
        stats: HudMetrics {
            status: "Interpolation x2",
            input: 240.0,
            unique: 63.5,
            generated: 63.4,
            drawn: 127.0,
            copy_ms: 0.6,
            network: Some((856, 480)),
            model: "FlyHighFG2s",
            intervals: (0..120).map(|i| if i == 90 { 30.0 } else { 7.9 }).collect(),
            age_ms: 14.2,
            display_ms: 5.3,
            gaps_ms: Some((8.7, 12.5)),
            extent: Some((1920, 1080)),
            late: 1,
            busy: 0,
            warp: Some(crate::session::WarpHud {
                calibration: Some(crate::session::WarpCalibration {
                    on: true,
                    captured: true,
                    r: 0.96,
                    lag_ms: 14.0,
                }),
                warped: 238.0,
                camera_ms: 6.2,
                missed: 0,
            }),
            recorded: Some(std::time::Duration::from_secs(754)),
            ..HudMetrics::default()
        },
        zones: Some(ZonePanel {
            report: Some(Report {
                gpu: true,
                sampled_hz: 239.2,
                zones: vec![first, second],
                captured: Instant::now(),
            }),
            ring_drops: 0,
            worker_drops: 0,
            missing_pts: 0,
        }),
    };
    let width = (FULL_WIDTH as f32 * hud.scale) as usize;
    let lines = lines(&hud.stats, hud.zones.as_ref(), hud.full);
    let total = height(&hud.stats, hud.zones.as_ref(), hud.full);
    let height = (total as f32 * hud.scale) as usize;
    let pixels = paint_offscreen(&hud, width, height)?;
    let mut bands = vec![(PAD, PAD + TITLE)];
    bands.extend((0..lines).map(|line| {
        let top = PAD + TITLE + line * LINE;
        (top, top + LINE)
    }));
    for band in bands {
        assert!(
            drawn(&pixels, width, hud.scale, band) > 25,
            "Empty HUD band {band:?}"
        );
    }
    let pixels = match std::env::var("FLYHIGHSCALING_TEST_HUD_BACKING")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        Some(backing) => paint_offscreen(&Hud { backing, ..hud }, width, height)?,
        None => pixels,
    };
    if let Some(path) = std::env::var_os("FLYHIGHSCALING_TEST_HUD_PPM") {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        writeln!(file, "P6\n{width} {}\n255", height * 2)?;
        for p in pixels.as_chunks::<4>().0 {
            file.write_all(&[p[2], p[1], p[0]])?;
        }
        for p in pixels.as_chunks::<4>().0 {
            file.write_all(&[0, p[3], 0])?;
        }
        file.flush()?;
    }
    Ok(())
}

#[test]
fn dark_text_keeps_the_coverage() -> Result<()> {
    let hud = |dark| Hud {
        hz: 240,
        scale: 1.,
        shade: if dark { 1. } else { 0. },
        backing: 0.,
        full: true,
        numbers: None,
        uncapped: false,
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: None,
        covered_by: None,
        zones: None,
        stats: HudMetrics {
            status: "Interpolation x2",
            unique: 63.5,
            drawn: 127.0,
            age_ms: 14.2,
            display_ms: 5.3,
            gaps_ms: Some((8.7, 12.5)),
            extent: Some((1920, 1080)),
            late: 3,
            busy: 12,
            ..HudMetrics::default()
        },
    };
    let width = FULL_WIDTH as usize;
    let height = height(&hud(false).stats, None, true) as usize;
    let light = paint_offscreen(&hud(false), width, height)?;
    let dark = paint_offscreen(&hud(true), width, height)?;
    let (mut black, mut red) = (0, 0);
    for (light, dark) in light.as_chunks::<4>().0.iter().zip(dark.as_chunks::<4>().0) {
        assert_eq!(light[3], dark[3], "the same coverage");
        assert!(dark[..3].iter().all(|&c| c <= dark[3]), "premultiplied");
        if dark[3] > 200 {
            if dark[2] > 100 {
                red += 1;
            } else if dark[..3].iter().all(|&c| c <= 0x10) {
                black += 1;
            }
        }
    }
    assert!(black > 100 && red > 20, "{black} black, {red} red");
    Ok(())
}

#[test]
fn backdrop_follows_the_picture_under_the_hud() {
    let frame = |level: u8| Picture {
        sequence: 1,
        width: 64,
        height: 32,
        arrived: Instant::now(),
        pixels: Pixels::Cpu(vec![level; 64 * 32 * 4].into()),
        held: None,
    };
    let region = (8, 4, 40, 20);
    let mut backdrop = Backdrop::default();
    assert!(backdrop.sample(&frame(250), region).unwrap().is_some());
    assert!(backdrop.dark);
    assert_eq!(backdrop.sample(&frame(128), region).unwrap(), None);
    assert!(backdrop.dark);
    assert!(backdrop.sample(&frame(20), region).unwrap().is_some());
    assert!(!backdrop.dark);
    assert_eq!(backdrop.sample(&frame(128), region).unwrap(), None);
    assert!(!backdrop.dark);

    let mut pixels = vec![0_u8; 64 * 32 * 4];
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if index % 64 < 32 {
            *pixel = [255; 4];
        }
    }
    let half = Picture {
        pixels: Pixels::Cpu(pixels.into()),
        ..frame(0)
    };
    backdrop.sample(&half, (32, 0, 64, 32)).unwrap();
    assert!(!backdrop.dark, "the dark half");
    backdrop.sample(&half, (0, 0, 32, 32)).unwrap();
    assert!(backdrop.dark, "the white half");
}

#[test]
fn the_hud_covers_the_frame_where_it_stretches_over_it() {
    let bounds = RECT {
        left: 100,
        top: 50,
        right: 1060,
        bottom: 590,
    };
    let area = |left, top, right, bottom| RECT {
        left,
        top,
        right,
        bottom,
    };
    assert_eq!(
        covered(area(112, 62, 342, 200), bounds, (1920, 1080)),
        Some((24, 24, 484, 300))
    );
    assert_eq!(
        covered(area(1000, 62, 2000, 200), bounds, (1920, 1080)),
        Some((1800, 24, 1920, 300))
    );
    assert_eq!(
        covered(area(1100, 62, 1200, 200), bounds, (1920, 1080)),
        None
    );
}

fn paint_offscreen(hud: &Hud, width: usize, height: usize) -> Result<Vec<u8>> {
    layer(hud, (width as i32, height as i32), |_, pixels, _| {
        pixels.to_vec()
    })
}

#[test]
fn the_counter_alone_is_one_line() {
    let shared = Shared::default();
    let stats = shared.hud_metrics();
    assert_eq!(height(&stats, None, false), PAD + MARK + PAD);
    assert_eq!(lines(&stats, None, false), 0);
    assert!(lines(&stats, None, true) >= 4);
}

#[test]
fn an_idle_counter_is_the_mark_alone() -> Result<()> {
    let hud = Hud {
        hz: 240,
        scale: 1.,
        shade: 0.,
        backing: 0.,
        full: false,
        numbers: None,
        uncapped: false,
        stats: Shared::default().hud_metrics(),
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: None,
        covered_by: None,
        zones: None,
    };
    let (width, height) = (WIDTH as usize, height(&hud.stats, None, false) as usize);
    let pixels = paint_offscreen(&hud, width, height)?;
    let bright = |columns: std::ops::Range<usize>| {
        (0..height)
            .flat_map(|y| columns.clone().map(move |x| (y * width + x) * 4))
            .filter(|&at| pixels[at..at + 3].iter().any(|&c| c > 110))
            .count()
    };
    assert!(bright(0..(PAD + MARK) as usize) > 25, "the mark");
    assert_eq!(
        bright((PAD + MARK + 2) as usize..width),
        0,
        "nothing after it"
    );
    Ok(())
}

#[test]
fn the_text_colour_turns_gradually() {
    let start = Instant::now();
    let mut shade = Shade::default();
    let mut dark = true;
    assert_eq!(shade.toward(dark, start), 1.);
    assert!(!shade.turning(dark));
    dark = false;
    let first = shade.toward(dark, start + Duration::from_millis(330));
    assert!(first > 0.9, "{first}");
    let mut at = start + Duration::from_millis(330);
    let mut drawings = 0;
    while shade.turning(dark) {
        at += STEP;
        shade.toward(dark, at);
        drawings += 1;
    }
    assert!(
        drawings + 1 >= (TURN.as_millis() / STEP.as_millis()) as usize,
        "{drawings}"
    );
    assert_eq!(shade.toward(dark, at), 0.);
}

#[test]
fn the_counter_runs_to_new_numbers() {
    let start = Instant::now();
    let mut readout = Readout::default();
    let (shown, running) = readout.follow([Some(60.), Some(120.), Some(120.), None], start);
    assert_eq!(shown, [60., 120., 120., 0.]);
    assert!(!running);
    let (shown, running) = readout.follow(
        [Some(120.), Some(121.), Some(121.), Some(15.)],
        start + MEASURE,
    );
    assert!(shown[0] > 60. && shown[0] < 120., "{shown:?}");
    assert_eq!(shown[1], 121., "a wobble shows as it is");
    assert_eq!(shown[3], 15.);
    assert!(running);
    let mut at = start + MEASURE;
    for _ in 0..60 {
        at += STEP;
        readout.follow([Some(120.), Some(120.), Some(120.), Some(15.)], at);
    }
    let (shown, running) =
        readout.follow([Some(120.), Some(120.), Some(120.), Some(15.)], at + STEP);
    assert_eq!(shown, [120., 120., 120., 15.]);
    let (shown, _) = readout.follow([Some(30.), Some(30.), Some(30.), Some(15.)], at + STEP * 2);
    assert_eq!(shown[0], 120.);
    assert!(!running);
}

#[test]
fn the_counter_has_one_margin_all_round() -> Result<()> {
    let stats = HudMetrics {
        unique: 64.,
        drawn: 240.,
        age_ms: 14.,
        display_ms: 4.8,
        ..HudMetrics::default()
    };
    let hud = Hud {
        hz: 240,
        scale: 2.,
        shade: 0.,
        backing: 0.,
        full: false,
        numbers: None,
        uncapped: false,
        stats,
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: None,
        covered_by: None,
        zones: None,
    };
    let (width, height) = (
        (WIDTH as f32 * hud.scale) as usize,
        (super::height(&hud.stats, None, false) as f32 * hud.scale) as usize,
    );
    let pixels = paint_offscreen(&hud, width, height)?;
    let kept = fit(&pixels, (width, height), hud.scale);
    let pixels = crop(&pixels, width, kept);
    let painted = |x: usize, y: usize| pixels[(y * kept + x) * 4 + 3] > 0;
    let rows: Vec<usize> = (0..height)
        .filter(|&y| (0..kept).any(|x| painted(x, y)))
        .collect();
    let columns: Vec<usize> = (0..kept)
        .filter(|&x| (0..height).any(|y| painted(x, y)))
        .collect();
    let (top, bottom) = (rows[0], height - 1 - rows[rows.len() - 1]);
    let (left, right) = (columns[0], kept - 1 - columns[columns.len() - 1]);
    let pad = (PAD as f32 * hud.scale) as usize;
    for (side, margin) in [("top", top), ("bottom", bottom), ("left", left)] {
        assert!(margin.abs_diff(pad) <= 1, "{side} {margin}, padding {pad}");
    }
    let step = (WIDTH_STEP as f32 * hud.scale) as usize;
    assert!(
        right + 1 >= pad && right <= pad + step,
        "right {right}, padding {pad}"
    );
    Ok(())
}

#[test]
fn the_uncapped_counter_fits_its_width() -> Result<()> {
    let hud = Hud {
        hz: 240,
        scale: 2.,
        shade: 0.,
        backing: 0.,
        full: false,
        numbers: None,
        uncapped: true,
        stats: HudMetrics {
            unique: 60.,
            drawn: 960.,
            age_ms: 14.,
            display_ms: 0.,
            ..HudMetrics::default()
        },
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: Some(0.99),
        covered_by: None,
        zones: None,
    };
    let (width, height) = (
        (WIDTH as f32 * hud.scale) as usize,
        (super::height(&hud.stats, None, false) as f32 * hud.scale) as usize,
    );
    let pixels = paint_offscreen(&hud, width, height)?;
    let last = (0..width)
        .rev()
        .find(|&x| (0..height).any(|y| pixels[(y * width + x) * 4 + 3] > 0))
        .unwrap();
    let pad = (PAD as f32 * hud.scale) as usize;
    if let Some(path) = std::env::var_os("FLYHIGHSCALING_TEST_HUD_PPM") {
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        writeln!(file, "P6\n{width} {height}\n255")?;
        for p in pixels.as_chunks::<4>().0 {
            file.write_all(&[p[2], p[1], p[0]])?;
        }
        file.flush()?;
    }
    assert!(
        last + pad < width,
        "painted to {} units of {WIDTH}",
        (last as f32 / hud.scale).ceil()
    );
    Ok(())
}

#[test]
fn the_mark_alone_has_an_even_ground() -> Result<()> {
    for scale in [0.75, 1., 1.25, 1.5, 2.] {
        let hud = Hud {
            hz: 240,
            scale,
            shade: 0.,
            backing: 1.,
            full: false,
            numbers: None,
            uncapped: false,
            stats: Shared::default().hud_metrics(),
            own: None,
            pacer: None,
            way: Way::default(),
            overloaded: None,
            covered_by: None,
            zones: None,
        };
        let size = (
            (WIDTH as f32 * scale).round() as i32,
            (height(&hud.stats, None, false) as f32 * scale).round() as i32,
        );
        let (pixels, kept) = layer(&hud, size, |_, pixels, kept| {
            (crop(pixels, size.0 as usize, kept), kept)
        })?;
        let tall = size.1 as usize;
        assert_eq!(kept, tall, "a square at {scale}");
        if let Some(folder) = std::env::var_os("FLYHIGHSCALING_TEST_PICTURES") {
            let name = format!("mark-{scale}-{kept}x{tall}.bgra");
            std::fs::write(std::path::Path::new(&folder).join(name), &pixels)?;
        }
        let bright = |x: usize, y: usize| pixels[(y * kept + x) * 4] > 60;
        let columns: Vec<usize> = (0..kept)
            .filter(|&x| (0..tall).any(|y| bright(x, y)))
            .collect();
        let rows: Vec<usize> = (0..tall)
            .filter(|&y| (0..kept).any(|x| bright(x, y)))
            .collect();
        let margins = [
            columns[0],
            kept - 1 - columns[columns.len() - 1],
            rows[0],
            tall - 1 - rows[rows.len() - 1],
        ];
        let (least, most) = (margins.iter().min().unwrap(), margins.iter().max().unwrap());
        assert!(most - least <= 2, "{margins:?} at {scale}");
    }
    Ok(())
}

#[test]
fn a_hidden_picture_has_no_delay_figure() {
    assert_eq!(delay_text(14.4, 240.), "14");
    assert_eq!(delay_text(f32::NAN, 240.), "—");
    assert_eq!(delay_text(14.4, 0.), "—");
}

#[test]
fn the_smoothness_is_a_second_line() -> Result<()> {
    let mut hud = Hud {
        hz: 144,
        scale: 1.5,
        shade: 0.,
        backing: 1.,
        full: false,
        numbers: None,
        uncapped: false,
        stats: HudMetrics {
            unique: 30.,
            drawn: 120.,
            age_ms: 93.,
            display_ms: 1.,
            motion: Some(Some(crate::session::Motion {
                fps: 108.,
                longest_ms: 13.9,
            })),
            ..Shared::default().hud_metrics()
        },
        own: None,
        pacer: None,
        way: Way::default(),
        overloaded: None,
        covered_by: None,
        zones: None,
    };
    let one = PAD + MARK + PAD;
    let both = height(&hud.stats, None, false);
    assert_eq!(both, one + LINE + PAD);
    let (width, height) = (
        (WIDTH as f32 * hud.scale) as usize,
        (both as f32 * hud.scale) as usize,
    );
    let pixels = paint_offscreen(&hud, width, height)?;
    if let Ok(path) = std::env::var("FLYHIGHSCALING_HUD_SHOT") {
        std::fs::write(format!("{path}-{width}x{height}.bgra"), &pixels)?;
    }
    let below = |pixels: &[u8]| {
        ((one as f32 * hud.scale) as usize * width..width * height)
            .filter(|at| pixels[at * 4..at * 4 + 3].iter().any(|&c| c > 200))
            .count()
    };
    assert!(below(&pixels) > 100);
    // while the window itself is shown there is nothing to say, and the overlay keeps its size
    hud.stats.motion = Some(None);
    assert_eq!(super::height(&hud.stats, None, false), both);
    assert!(below(&paint_offscreen(&hud, width, height)?) < below(&pixels));
    Ok(())
}

#[test]
#[ignore = "needs a display; opens two small windows off the screen for a few seconds"]
fn the_counter_costs_no_refresh() {
    use super::super::{PRESENT_LEAD, Timer, VBlank, open_hud};
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDPREV, GetWindow, GetWindowRect, IsWindowVisible, SWP_NOZORDER,
    };
    let bounds = RECT {
        left: -9000,
        top: -9000,
        right: -8000,
        bottom: -8200,
    };
    // the present thread's loop: it waits for the refresh, then until just before the next one
    let seen = |target: Target, counter: bool| {
        let output = open_hud().unwrap();
        unsafe {
            SetWindowPos(
                output.0,
                None,
                -9000,
                -9000,
                1000,
                800,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
            .unwrap();
        }
        let shared = Arc::new(Shared::default());
        let painter = counter.then(|| Painter::start(shared.clone(), Place::Window));
        let (mut vblank, timer) = (VBlank::new(target.monitor()), Timer::new());
        let hz = target.refresh_hz();
        let (mut refreshes, started) = (0, Instant::now());
        while started.elapsed() < Duration::from_secs(5) {
            handle_messages();
            assert!(vblank.wait());
            let period = Duration::from_secs_f64(1.0 / f64::from(hz));
            let period = vblank.period().map_or(period, |p| p.min(period));
            timer.sleep(period.saturating_sub(PRESENT_LEAD));
            let now = Instant::now();
            shared.presented(true, true, now, now, refreshes);
            refreshes += 1;
            if let Some(painter) = &painter {
                painter.show(Scene {
                    output: output.0.0 as isize,
                    bounds,
                    frame: (1000, 800),
                    hz,
                    full: false,
                    way: Way::default(),
                    uncapped: false,
                    dark: false,
                    aside: false,
                });
            }
        }
        // the counter is there: over the output, and as wide as its text
        let over = unsafe { GetWindow(output.0, GW_HWNDPREV) }.unwrap_or_default();
        let mut area = RECT::default();
        let shown = unsafe {
            GetWindowRect(over, &mut area).is_ok()
                && IsWindowVisible(over).as_bool()
                && area.left >= bounds.left
                && area.right <= bounds.right
                && area.right > area.left
        };
        assert_eq!(shown, counter);
        refreshes as f64 / started.elapsed().as_secs_f64()
    };
    let monitors = crate::capture::monitors().unwrap();
    thread::scope(|scope| {
        for monitor in &monitors {
            let target = monitor.target;
            scope.spawn(move || {
                let (without, with) = thread::scope(|scope| {
                    let without = scope.spawn(|| seen(target, false));
                    let with = scope.spawn(|| seen(target, true));
                    (without.join().unwrap(), with.join().unwrap())
                });
                let hz = target.refresh_hz();
                println!("{hz} Hz: {without:.1} refreshes a second, {with:.1} with the counter");
                assert!(with > without - 1.0);
            });
        }
    });
}
