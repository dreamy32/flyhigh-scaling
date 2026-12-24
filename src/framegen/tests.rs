use super::*;
use crate::test_support::{Gpu, runtime};

trait GenerateInMemory {
    fn generate(&mut self, t: f32) -> Result<Option<Vec<u8>>>;
}

impl GenerateInMemory for Stream {
    fn generate(&mut self, t: f32) -> Result<Option<Vec<u8>>> {
        self.generate_slot(t)?.map(|out| self.read(out)).transpose()
    }
}

trait ClassifyNow {
    fn classify(&mut self, previous: u32, slot: u32) -> Result<Option<Classification>>;
}

impl ClassifyNow for Stream {
    fn classify(&mut self, previous: u32, slot: u32) -> Result<Option<Classification>> {
        if !self.classify_begin(previous, slot)? {
            return Ok(None);
        }
        loop {
            if let Some(class) = self.classified()? {
                return Ok(Some(class));
            }
            std::thread::yield_now();
        }
    }
}

#[test]
fn the_bundled_engine_is_the_one_the_tests_pin() {
    let script = include_str!("../../scripts/setup-flyhigh.ps1");
    assert!(
        script.contains(&format!("$version = '{FLYHIGH_VERSION}'")),
        "scripts/setup-flyhigh.ps1 pins another FlyHigh than {FLYHIGH_VERSION}"
    );
}

#[test]
#[ignore = "loads the FlyHigh runtime from runtime/flyhigh or FLYHIGHSCALING_SMOKE_ENGINE"]
fn pacer_defaults_cross_the_abi_intact() {
    let options = runtime().pacer_defaults().unwrap();
    println!("{options:?}");
    assert_eq!(options.max_factor, 8);
    assert_eq!(options.limit_to_display, 1);
    assert_eq!(
        (options.delay_floor_ms, options.delay_max_ms),
        (60.0, 180.0)
    );
    assert_eq!(options.queue_capacity, 24);
    assert_eq!(options.penalty_max, 3);
    assert_eq!(options.motion_adaptive, 1);
    assert_eq!(options.gpu_timestamps, 1);
    assert_eq!(options.low_latency, 0);
    assert_eq!(options.spread, 1.0);
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn pacer_takes_every_output_rate() {
    let runtime = runtime();
    for (mode, factor, target_fps) in [(0, 2, 144.), (1, 4, 144.), (2, 2, 144.), (3, 2, 90.)] {
        let mut options = runtime.pacer_defaults().unwrap();
        options.mode = mode;
        options.factor = factor;
        options.target_fps = target_fps;
        let mut pacer = Pacer::new(runtime.clone(), &options).unwrap();
        pacer.tick(0.0).unwrap();
        let report = pacer.report();
        println!("mode {mode}: {report}");
        assert!(report.contains('{'), "mode {mode}: {report}");
    }
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn pacer_takes_new_options_while_running() {
    let runtime = runtime();
    let mut pacer = Pacer::new(runtime.clone(), &runtime.pacer_defaults().unwrap()).unwrap();
    pacer.tick(0.0).unwrap();
    let mut options = pacer.options();
    options.mode = 1;
    options.factor = 3;
    pacer.set_options(5.0, &options).unwrap();
    pacer.tick(10.0).unwrap();
    assert_eq!((pacer.options().mode, pacer.options().factor), (1, 3));
    let report: serde_json::Value = serde_json::from_str(&pacer.report()).unwrap();
    assert_eq!(report["mode"]["factor"], 3, "{report}");
}

#[test]
fn fast_quality_runs_the_network_at_a_third_of_the_lines() {
    use crate::preferences::Quality::{Fast, Maximum, Normal};
    assert_eq!(internal_size(Normal, (1920, 1080)), (0, 0));
    assert_eq!(internal_size(Normal, (1440, 810)), (0, 0));
    assert_eq!(internal_size(Normal, (960, 540)), (856, 480));
    assert_eq!(internal_size(Normal, (960, 600)), (768, 480));
    assert_eq!(internal_size(Normal, (854, 480)), (0, 0));
    for size in [
        (1920, 1080),
        (1920, 1032),
        (2560, 1080),
        (5120, 1440),
        (1280, 720),
    ] {
        assert_eq!(internal_size(Maximum, size), (0, 0));
    }
    assert_eq!(internal_size(Fast, (1920, 1080)), (624, 352));
    assert_eq!(internal_size(Fast, (2560, 1440)), (624, 352));
    assert_eq!(internal_size(Fast, (3440, 1440)), (840, 352));
    assert_eq!(internal_size(Fast, (1080, 1920)), (352, 624));
    assert_eq!(internal_size(Fast, (1600, 900)), (520, 296));
    assert_eq!(internal_size(Fast, (1440, 810)), (472, 264));
    assert_eq!(internal_size(Fast, (960, 540)), (472, 264));
    assert_eq!(internal_size(Fast, (600, 340)), (464, 264));
    assert_eq!(internal_size(Fast, (400, 260)), (0, 0));
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn fast_quality_stream_generates_1080p() {
    const W: usize = 1920;
    let generation = crate::preferences::Generation {
        quality: crate::preferences::Quality::Fast,
        ..Default::default()
    };
    let mut stream = Stream::new(
        runtime(),
        (1920, 1080),
        &generation,
        crate::preferences::Content::Game,
    )
    .unwrap();
    let frame = |x: usize| {
        let mut rgba = vec![255_u8; W * 1080 * 4];
        for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
            let (row, column) = (i / W, i % W);
            let value = if (400..600).contains(&row) && (x..x + 100).contains(&column) {
                230
            } else {
                40 + ((row / 16 + column / 16) % 2 * 30) as u8
            };
            pixel[..3].fill(value);
        }
        rgba
    };
    for (n, x) in [800, 840, 880].into_iter().enumerate() {
        let slot = stream.write_rgba(&frame(x)).unwrap();
        stream.push(slot, n as f64 * 1000.0 / 60.0, false).unwrap();
    }
    let mid = stream.generate(0.5).unwrap().expect("no in-between");
    let at = |column: usize| mid[(500 * W + column) * 4];
    println!("{}", stream.report());
    assert!(at(910) > 180 && at(970) < 120, "{} {}", at(910), at(970));
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn maximum_quality_refines_motion_where_it_fits() {
    const W: usize = 1920;
    let generation = crate::preferences::Generation {
        quality: crate::preferences::Quality::Maximum,
        ..Default::default()
    };
    let mut stream = Stream::new(
        runtime(),
        (1920, 1080),
        &generation,
        crate::preferences::Content::Game,
    )
    .unwrap();
    let frame = |x: usize| {
        let mut rgba = vec![255_u8; W * 1080 * 4];
        for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
            let (row, column) = (i / W, i % W);
            let value = if (400..600).contains(&row) && (x..x + 100).contains(&column) {
                230
            } else {
                40 + ((row / 16 + column / 16) % 2 * 30) as u8
            };
            pixel[..3].fill(value);
        }
        rgba
    };
    for (n, x) in [800, 840, 880].into_iter().enumerate() {
        let slot = stream.write_rgba(&frame(x)).unwrap();
        stream.push(slot, n as f64 * 1000.0 / 60.0, false).unwrap();
    }
    let mid = stream.generate(0.5).unwrap().expect("no in-between");
    let at = |column: usize| mid[(500 * W + column) * 4];
    let report: serde_json::Value = serde_json::from_str(&stream.report()).unwrap();
    println!("{report}");
    let lines = report["internal_height"].as_u64().unwrap();
    if report["precise_motion"] == true {
        assert!(lines >= 800, "{report}");
        assert_eq!(stream.model(), "FlyHighFG2");
    } else {
        assert!(lines <= 480, "{report}");
    }
    assert_eq!(report["blend"], "fh_v1", "{report}");
    assert!(at(910) > 180 && at(970) < 120, "{} {}", at(910), at(970));
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn stream_and_pacer_present_generated_frames() {
    let mids = present_moving_bar(crate::preferences::Content::Game);
    assert!(mids > 60, "the pacer presented generated frames");
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn video_mode_presents_generated_frames() {
    for content in [
        crate::preferences::Content::Video,
        crate::preferences::Content::Anime,
    ] {
        let mids = present_moving_bar(content);
        assert!(
            mids > 60,
            "{content:?}: the pacer presented generated frames"
        );
    }
}

fn present_moving_bar(content: crate::preferences::Content) -> u32 {
    use crate::preferences::Content;
    let video = matches!(content, Content::Video | Content::Anime);
    let runtime = runtime();
    println!("{}", runtime.info);
    let size = (320, 180);
    let mut stream = Stream::new(runtime.clone(), size, &Default::default(), content).unwrap();
    let mut options = runtime.pacer_defaults().unwrap();
    options.lookahead = u32::from(video);
    let mut pacer = Pacer::new(runtime.clone(), &options).unwrap();
    let frame = |n: u32| {
        let mut pixels = vec![0_u8; 320 * 180 * 4];
        for y in 0..180 {
            for x in 0..320 {
                let at = (y * 320 + x) * 4;
                let inside = (x as u32).abs_diff(40 + n * 6 % 240) < 12;
                pixels[at..at + 4].copy_from_slice(&if inside {
                    [40, 200, 40, 255]
                } else {
                    [30, 30, 30, 255]
                });
            }
        }
        pixels
    };
    let mut previous_slot = None::<u32>;
    let mut pushed: Vec<u32> = Vec::new();
    let (mut mids, mut sources, mut generated, mut foreign) = (0, 0, 0, 0);
    let mut factor = 0;
    let mut shown = 0;
    let mut serve = |pacer: &mut Pacer,
                     stream: &mut Stream,
                     requests: Vec<Request>,
                     pushed: &[u32],
                     now: f64| {
        for request in requests {
            if shown < 6 {
                shown += 1;
                println!(
                    "request ({}, {}) t {:.2}; pushed {:?}",
                    request.previous,
                    request.current,
                    request.t,
                    &pushed[pushed.len().saturating_sub(3)..]
                );
            }
            if (Some(request.previous), Some(request.current)) != interval(pushed, video) {
                foreign += 1;
                continue;
            }
            let deadline = pacer.request_deadline(request.id);
            if request.retime == 0 {
                assert!(
                    deadline >= request.due_ms,
                    "{deadline} < {}",
                    request.due_ms
                );
            }
            match stream.generate(request.t).unwrap() {
                Some(_) => {
                    generated += 1;
                    pacer.generated(now, request.id, 1000 + generated).unwrap()
                }
                None => pacer.skipped(request.id).unwrap(),
            }
        }
    };
    let (source_period, tick_period) = (1000.0 / 30.0, 1000.0 / 120.0);
    let mut next_source = 0.0;
    let (moving, total) = (120 * 3, 120 * 4);
    let mut last_source_shown = 0;
    for step in 0..total {
        let now = f64::from(step) * tick_period;
        if step < moving && now >= next_source {
            let n = (next_source / source_period).round() as u32;
            let slot = stream.write_rgba(&frame(n)).unwrap();
            let kind = previous_slot
                .and_then(|previous| stream.classify(previous, slot).unwrap())
                .unwrap_or_default();
            let id = 500 + n;
            pacer
                .source_frame(
                    now,
                    &SourceFrame {
                        id,
                        pts_ms: next_source,
                        kind: kind.kind,
                        has_motion: u32::from(previous_slot.is_some()),
                        motion: kind.motion,
                        skipped: 0,
                    },
                )
                .unwrap();
            let requests = pacer.requests().unwrap();
            serve(&mut pacer, &mut stream, requests, &pushed, now);
            stream
                .push(slot, next_source, !pacer.wants_pair().unwrap())
                .unwrap();
            previous_slot = Some(slot);
            pushed.push(id);
            next_source += source_period;
        }
        let tick = pacer.tick(now).unwrap();
        let requests = pacer.requests().unwrap();
        serve(&mut pacer, &mut stream, requests, &pushed, now);
        if tick.has_present == 1 {
            if tick.frame_kind == 1 {
                assert!(tick.frame_id > 1000, "output id echoed: {tick:?}");
                mids += 1;
            } else {
                assert!(tick.frame_id >= 500, "source id echoed: {tick:?}");
                sources += 1;
                last_source_shown = tick.frame_id;
            }
        }
        factor = tick.factor;
    }
    println!(
        "{content:?}: sources shown {sources}, mids shown {mids}, generated {generated},              requests for another interval {foreign}, factor {factor}"
    );
    println!("{}", pacer.report());
    let last_pushed = *pushed.last().unwrap();
    println!("{content:?}: last pushed {last_pushed}, last source shown {last_source_shown}");
    assert_eq!(
        last_source_shown, last_pushed,
        "{content:?}: the last frame of a source that stopped changing is shown"
    );
    mids
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn cost_breakdown_1080p() {
    use std::time::Instant;
    let runtime = runtime();
    let size = (1920, 1080);
    for factor in [2_u32, 4] {
        let mut stream = Stream::new(
            runtime.clone(),
            size,
            &Default::default(),
            crate::preferences::Content::Game,
        )
        .unwrap();
        let frame = |n: u32| {
            let mut pixels = vec![30_u8; 1920 * 1080 * 4];
            for y in 0..1080 {
                for x in 0..1920_u32 {
                    if x.abs_diff(200 + n * 16 % 1500) < 40 {
                        let at = (y * 1920 + x as usize) * 4;
                        pixels[at..at + 4].copy_from_slice(&[40, 200, 40, 255]);
                    }
                }
            }
            pixels
        };
        let frames: Vec<Vec<u8>> = (0..8).map(frame).collect();
        let (mut upload, mut pair, mut generate, mut swap, mut download, mut wait) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let mut pixels = vec![0_u8; 1920 * 1080 * 4];
        let rounds = 30;
        for round in 0..rounds + 2 {
            let started = Instant::now();
            let slot = stream.write_rgba(&frames[round % 8]).unwrap();
            let uploaded = started.elapsed().as_secs_f64() * 1000.0;
            let started = Instant::now();
            stream.push(slot, round as f64 * 33.3, false).unwrap();
            let paired = started.elapsed().as_secs_f64() * 1000.0;
            let started = Instant::now();
            let mut made = 0;
            let mut downloading = 0.0;
            for i in (1..factor).filter(|_| round > 0) {
                let out = stream.own_output().unwrap();
                let api = stream.api();
                let wrote = unsafe {
                    (api.stream_generate)(
                        stream.handle.as_ptr(),
                        stream.engine(),
                        i as f32 / factor as f32,
                        out,
                    )
                };
                if wrote == 1 {
                    let read = |pixels: &mut Vec<u8>| unsafe {
                        (api.stream_read)(
                            stream.handle.as_ptr(),
                            stream.engine(),
                            out,
                            pixels.as_mut_ptr(),
                            pixels.len(),
                        )
                    };
                    let first = Instant::now();
                    read(&mut pixels);
                    let waited = first.elapsed().as_secs_f64() * 1000.0;
                    let copy = Instant::now();
                    let length = read(&mut pixels);
                    if round >= 2 {
                        wait += waited;
                    }
                    downloading += copy.elapsed().as_secs_f64() * 1000.0;
                    made += usize::from(length > 0);
                }
            }
            let generated = started.elapsed().as_secs_f64() * 1000.0;
            if round >= 2 {
                download += downloading;
            }
            let started = Instant::now();
            crate::gpu_frames::swap_red_blue(&mut pixels);
            let swapped = started.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(made);
            if round >= 2 {
                upload += uploaded;
                pair += paired;
                generate += generated;
                swap += swapped;
            }
        }
        let n = rounds as f64;
        println!(
            "x{factor} linear_t {}: upload {:.2} ms, pair {:.2} ms, {} mids incl. download {:.2} ms                  ({:.2} each), first read (GPU wait + copy) {:.2} ms, a copy alone {:.2} ms, colour swap {:.2} ms",
            std::env::var_os("FLYHIGHSCALING_BENCH_LINEAR_T").is_some(),
            upload / n,
            pair / n,
            factor - 1,
            generate / n,
            generate / n / f64::from(factor - 1),
            wait / n / f64::from(factor - 1),
            download / n / f64::from(factor - 1),
            swap / n
        );
    }
}

#[test]
#[ignore = "requires the extracted FlyHigh release and a GPU"]
fn imported_d3d11_frames_match_uploaded_ones() {
    let runtime = runtime();
    let size = (320_u32, 180_u32);
    let frame = |n: u32| {
        let mut pixels = vec![0_u8; 320 * 180 * 4];
        for y in 0..180 {
            for x in 0..320_u32 {
                let at = (y * 320 + x as usize) * 4;
                pixels[at..at + 4].copy_from_slice(&if x.abs_diff(60 + n * 40) < 12 {
                    [40, 200, 40, 255]
                } else {
                    [20, 30, 160, 255]
                });
            }
        }
        pixels
    };
    let (first, second) = (frame(0), frame(1));
    let content = crate::preferences::Content::Game;

    let mut uploaded = Stream::new(runtime.clone(), size, &Default::default(), content).unwrap();
    for (pts, pixels) in [(0.0, &first), (33.3, &second)] {
        let mut rgba = pixels.clone();
        crate::gpu_frames::swap_red_blue(&mut rgba);
        let slot = uploaded.write_rgba(&rgba).unwrap();
        uploaded.push(slot, pts, false).unwrap();
    }
    let expected = uploaded.generate(0.5).unwrap().expect("a generated frame");

    let mut gpu = Gpu::new();
    let mut imported = Stream::new(runtime.clone(), size, &Default::default(), content).unwrap();
    let mut textures = Vec::new();
    for (pts, pixels) in [(0.0, &first), (33.3, &second)] {
        let texture = gpu.capture(size, pixels).expect("a new frame");
        let slot = imported.import_d3d11(texture.handle()).unwrap();
        println!("imported slot {slot}");
        imported.push(slot, pts, false).unwrap();
        textures.push(texture);
    }
    let actual = imported.generate(0.5).unwrap().expect("a generated frame");

    let background = &actual[..4];
    println!("background {background:?} (uploaded {:?})", &expected[..4]);
    assert!(
        background[0] > 140 && background[2] < 40,
        "RGBA red background: {background:?}"
    );
    let differs = expected
        .iter()
        .zip(&actual)
        .filter(|(a, b)| a.abs_diff(**b) > 8)
        .count();
    println!(
        "bytes differing by more than 8: {differs} of {}",
        actual.len()
    );
    assert!(
        differs < actual.len() / 100,
        "the imported frames read as the uploaded ones"
    );
}

fn interval(pushed: &[u32], video: bool) -> (Option<u32>, Option<u32>) {
    let back = usize::from(video);
    let at = |from_end: usize| {
        pushed
            .len()
            .checked_sub(from_end + back)
            .and_then(|index| pushed.get(index).copied())
    };
    (at(2), at(1))
}

#[test]
#[ignore = "requires the extracted FlyHigh release and a recorded trace"]
fn replayed_trace_presents_every_source() {
    let path = std::env::var_os("FLYHIGHSCALING_REPLAY_TRACE").unwrap();
    let trace: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let runtime = runtime();
    let recorded = &trace["options"];
    let mut options = runtime.pacer_defaults().unwrap();
    options.mode = 0;
    options.max_factor = recorded["max_factor"].as_u64().unwrap() as u32;
    options.lookahead = u32::from(recorded["lookahead"].as_bool().unwrap());
    options.low_latency = u32::from(recorded["low_latency"].as_bool().unwrap());
    options.motion_adaptive = u32::from(recorded["motion_adaptive"].as_bool().unwrap());
    let mut pacer = Pacer::new(runtime, &options).unwrap();
    let mut sources: Vec<(u32, f64)> = Vec::new();
    let mut shown: Vec<(f64, u32, u32)> = Vec::new();
    for event in trace["events"].as_array().unwrap() {
        let t = event["t"].as_f64().unwrap();
        match event["kind"].as_str().unwrap() {
            "tick" => {
                let tick = pacer.tick(t).unwrap();
                if tick.has_present == 1 {
                    shown.push((t, tick.frame_kind, tick.frame_id));
                }
            }
            "source" => {
                let id = event["id"].as_u64().unwrap() as u32;
                let motion = event["motion"].as_f64();
                pacer
                    .source_frame(
                        t,
                        &SourceFrame {
                            id,
                            pts_ms: event["pts"].as_f64().unwrap(),
                            kind: match event["kind_of"].as_str().unwrap() {
                                "motion" => 0,
                                "cut" => 1,
                                _ => 2,
                            },
                            has_motion: u32::from(motion.is_some()),
                            motion: motion.unwrap_or_default(),
                            skipped: event["skipped"].as_u64().unwrap_or(0) as u32,
                        },
                    )
                    .unwrap();
                sources.push((id, t));
            }
            "cost" => {
                let stage = match event["stage"].as_str().unwrap() {
                    "pair" => 0,
                    "mid" => 1,
                    _ => 2,
                };
                pacer
                    .cost_sample(t, stage, event["ms"].as_f64().unwrap())
                    .unwrap();
            }
            "reset" => pacer.reset(t).unwrap(),
            "mode_change" => pacer.mode_change(t).unwrap(),
            other => panic!("event {other}"),
        }
    }
    let presented: std::collections::HashSet<u32> = shown
        .iter()
        .filter(|(_, kind, _)| *kind == 0)
        .map(|(_, _, id)| *id)
        .collect();
    let last = shown
        .iter()
        .rev()
        .find(|(_, kind, _)| *kind == 0)
        .unwrap()
        .2;
    let missing: Vec<_> = sources
        .iter()
        .filter(|(id, _)| *id < last && !presented.contains(id))
        .map(|(id, t)| format!("#{id}@{t:.0}"))
        .collect();
    println!(
        "sources {} · presented {} · never presented: {}",
        sources.len(),
        presented.len(),
        missing.join(", ")
    );
    assert!(missing.is_empty(), "source frames silently skipped");
}

#[test]
#[ignore = "requires the extracted FlyHigh release and a GPU"]
fn camera_warp_turns_a_frame_by_the_later_mouse_motion() {
    const SIZE: (u32, u32) = (640, 360);
    const GAIN: f64 = 0.5;
    let runtime = runtime();
    let generation = crate::preferences::Generation {
        camera_warp: true,
        ..Default::default()
    };
    let mut stream = Stream::new(
        runtime,
        SIZE,
        &generation,
        crate::preferences::Content::Game,
    )
    .unwrap();
    let view = |x: f64| -> Vec<u8> {
        let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
        let focal = 0.5 * w as f64 / 53_f64.to_radians().tan();
        let yaw = x / focal;
        let mut rgba = vec![255_u8; w * h * 4];
        for row in 0..h {
            for column in 0..w {
                let (dx, dy, dz) = (
                    column as f64 + 0.5 - 0.5 * w as f64,
                    row as f64 + 0.5 - 0.5 * h as f64,
                    focal,
                );
                let (dx, dz) = (
                    dx * yaw.cos() - dz * yaw.sin(),
                    dx * yaw.sin() + dz * yaw.cos(),
                );
                let (u, v) = (
                    dx.atan2(dz) * focal * 0.043,
                    dy.atan2(dx.hypot(dz)) * focal * 0.061,
                );
                let color = [
                    128.0 + 60.0 * (u + 0.7 * v).sin() + 40.0 * (2.3 * u - 1.1 * v).cos(),
                    128.0 + 70.0 * (1.7 * u).cos() * (0.9 * v).sin() + 30.0 * (3.1 * v + u).sin(),
                    128.0 + 50.0 * (0.6 * u - 1.9 * v).sin() + 45.0 * (2.9 * u + 0.3 * v).cos(),
                ];
                for (channel, value) in color.into_iter().enumerate() {
                    rgba[(row * w + column) * 4 + channel] = value.clamp(0.0, 255.0) as u8;
                }
            }
        }
        rgba
    };
    let counts = |ms: i64| (3.0 * (ms as f64 / 300.0).sin()).round();
    let mut position = 0.0;
    let mut ms = 0_i64;
    stream.set_mouse_captured(true).unwrap();
    let mut last = None;
    for frame in 0..300 {
        let pts = frame as f64 * 1000.0 / 60.0;
        while (ms as f64) < pts {
            ms += 1;
            let dx = counts(ms);
            position += dx;
            stream.mouse(ms as f64, dx, 0.0).unwrap();
        }
        let slot = stream.write_rgba(&view(position * GAIN)).unwrap();
        stream.push(slot, pts, false).unwrap();
        last = Some((slot, pts, position));
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    let report = stream.report();
    println!("{report}");
    let calibration = crate::session::tests_calibration(&report).expect("no calibration");
    assert!(calibration.on, "{calibration:?}");

    let (slot, pts, position) = last.unwrap();
    for step in 1..=10 {
        stream.mouse(ms as f64 + f64::from(step), 4.0, 0.0).unwrap();
    }
    let out = stream.own_output().unwrap();
    assert!(
        stream
            .warp_into(Held::Input { slot, pts_ms: pts }, ms as f64 + 11.0, out)
            .unwrap(),
        "the warp is on but turned nothing"
    );
    let turned = stream.read(out).unwrap();
    let error = |x: f64| -> u64 {
        let expected = view(x);
        let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
        (h / 3..2 * h / 3)
            .flat_map(|row| (w / 3..2 * w / 3).map(move |column| (row * w + column) * 4))
            .map(|i| u64::from(turned[i].abs_diff(expected[i])))
            .sum()
    };
    let best: i32 = (-60..=60)
        .map(|shift| (error(position * GAIN + f64::from(shift)), shift))
        .min()
        .unwrap()
        .1;
    println!("best match at {best:+} px of the frame's own view");
    assert!((best - 20).abs() <= 2, "turned by {best} px instead of 20");
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn memory_of_a_1080p_game_stream() {
    let vram = || {
        for _ in 0..40 {
            if let Some(sample) = crate::resources::latest() {
                return sample.vram as f64 / 1e6;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        f64::NAN
    };
    let before = vram();
    let runtime = runtime();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let loaded = vram();
    let generation = crate::preferences::Generation {
        quality: crate::preferences::Quality::Fast,
        static_frames: 16,
        ..Default::default()
    };
    let mut stream = Stream::new(
        runtime.clone(),
        (1920, 1080),
        &generation,
        crate::preferences::Content::Game,
    )
    .unwrap();
    let frame = vec![90_u8; 1920 * 1080 * 4];
    for n in 0..6 {
        let slot = stream.write_rgba(&frame).unwrap();
        stream.push(slot, n as f64 * 15.6, false).unwrap();
        if n > 0 {
            let _ = stream.generate(0.5).unwrap();
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
    let streaming = vram();
    println!(
        "process VRAM: start {before:.0} MB, engine loaded {loaded:.0} MB, streaming {streaming:.0} MB"
    );
    let report: serde_json::Value = serde_json::from_str(&runtime.report()).unwrap();
    println!(
        "{}",
        serde_json::to_string_pretty(&report["memory"]).unwrap()
    );
    let bytes = report["memory"]["frame_textures"]["live_bytes"]
        .as_u64()
        .unwrap();
    let slots = bytes / (1920 * 1080 * 4);
    assert!(slots <= 6, "{slots} frame slots");
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn static_protection_over_a_pan() {
    const W: usize = 1920;
    const H: usize = 1080;
    const STEP: usize = 16;
    let scene_width = W + 64 * STEP;
    let scene: Vec<[u8; 3]> = (0..scene_width * H)
        .map(|i| {
            let (y, x) = (i / scene_width, i % scene_width);
            let block = ((x / 37) * 7 + (y / 23) * 13) % 9;
            let stripe = ((x + y) / 5) % 2;
            let shade = (x as f32 * 0.011).sin() * 40. + (y as f32 * 0.017).cos() * 30.;
            let base = 70. + block as f32 * 14. + stripe as f32 * 12. + shade;
            let v = base.clamp(0., 255.) as u8;
            [v, v.saturating_add(20), v / 2 + 40]
        })
        .collect();
    let text = |x: usize, y: usize, x0: usize, y0: usize| {
        let (cx, cy) = (x - x0, y - y0);
        (cx % 14 < 9)
            && (cy % 30 < 22)
            && ((cx / 14 + cy / 30) % 3 != 0)
            && (cx % 14 < 2 || cy % 30 < 3 || cy % 30 > 18 || (cx / 14) % 2 == 0 && cx % 14 > 6)
    };
    let regions: [(&str, (usize, usize, usize, usize)); 5] = [
        ("opaque text", (60, 960, 420, 1010)),
        ("panel, its text", (1520, 80, 1840, 110)),
        ("panel, its ground", (1520, 150, 1840, 280)),
        ("crosshair", (940, 520, 980, 560)),
        ("changing counter", (1600, 975, 1720, 1030)),
    ];
    let frame = |n: usize| -> Vec<u8> {
        let offset = n * STEP;
        let mut rgba = vec![255_u8; W * H * 4];
        for y in 0..H {
            for x in 0..W {
                let mut c = scene[y * scene_width + x + offset];
                let inside = |(x0, y0, x1, y1): (usize, usize, usize, usize)| {
                    (x0..x1).contains(&x) && (y0..y1).contains(&y)
                };
                if inside((1500, 60, 1860, 300)) {
                    c = c.map(|v| v / 2);
                    if inside(regions[1].1) && text(x, y, 1520, 80) {
                        c = [240, 240, 240];
                    }
                }
                if inside(regions[0].1) && text(x, y, 60, 960) {
                    c = [250, 250, 250];
                }
                let (dx, dy) = (x.abs_diff(960), y.abs_diff(540));
                if (dx < 2 && dy < 20 && dy > 4) || (dy < 2 && dx < 20 && dx > 4) {
                    c = [60, 255, 60];
                }
                if inside(regions[4].1) && text(x + (n / 6) * 5, y, 1600, 975) {
                    c = [255, 210, 60];
                }
                rgba[(y * W + x) * 4..][..3].copy_from_slice(&c);
            }
        }
        rgba
    };
    let truth = |n: usize| -> Vec<u8> {
        let (a, b) = (frame(n), frame(n + 1));
        let half = n * STEP + STEP / 2;
        let mut rgba = b.clone();
        for y in 0..H {
            for x in 0..W {
                let i = (y * W + x) * 4;
                if a[i..i + 3] == b[i..i + 3] {
                    continue;
                }
                let mut c = scene[y * scene_width + x + half];
                if (1500..1860).contains(&x) && (60..300).contains(&y) {
                    c = c.map(|v| v / 2);
                }
                rgba[i..i + 3].copy_from_slice(&c);
            }
        }
        rgba
    };
    let error = |image: &[u8], expected: &[u8], (x0, y0, x1, y1): (usize, usize, usize, usize)| {
        let mut sum = 0.;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y * W + x) * 4;
                for c in 0..3 {
                    sum += f64::from(image[i + c].abs_diff(expected[i + c]));
                }
            }
        }
        sum / ((x1 - x0) * (y1 - y0) * 3) as f64
    };
    println!(
        "{:<20} {:>10} {:>10} {:>10} {:>10}",
        "mean error (0-255)", "off", "8 frames", "16 frames", "8 + cross"
    );
    let lines = |x: usize, y: usize| {
        let (dx, dy) = (x.abs_diff(960), y.abs_diff(540));
        (dx < 2 && dy < 20 && dy > 4) || (dy < 2 && dx < 20 && dx > 4)
    };
    let cross = crosshair_mask((W as u32, H as u32));
    let around = |x: usize, y: usize| cross[y * W + x] != 0 && !lines(x, y);
    let error_where = |image: &[u8], expected: &[u8], keep: &dyn Fn(usize, usize) -> bool| {
        let (mut sum, mut count) = (0., 0);
        for y in 500..580 {
            for x in 920..1000 {
                if keep(x, y) {
                    let i = (y * W + x) * 4;
                    for c in 0..3 {
                        sum += f64::from(image[i + c].abs_diff(expected[i + c]));
                    }
                    count += 3;
                }
            }
        }
        sum / f64::from(count.max(1))
    };
    let mut table: Vec<Vec<f64>> = vec![Vec::new(); regions.len() + 3];
    let quality = match std::env::var("FLYHIGHSCALING_BENCH_QUALITY").as_deref() {
        Ok("fast") => crate::preferences::Quality::Fast,
        Ok("maximum") => crate::preferences::Quality::Maximum,
        _ => crate::preferences::Quality::Normal,
    };
    println!("{quality:?}");
    for (keep_static, static_frames, protect_crosshair) in [
        (false, 8, false),
        (true, 8, false),
        (true, 16, false),
        (true, 8, true),
    ] {
        let generation = crate::preferences::Generation {
            keep_static,
            static_frames,
            protect_crosshair,
            quality,
            ..Default::default()
        };
        let mut stream = Stream::new(
            runtime(),
            (W as u32, H as u32),
            &generation,
            crate::preferences::Content::Game,
        )
        .unwrap();
        let mut sums = vec![0.; regions.len() + 3];
        let mut counted = 0;
        for n in 0..44 {
            let slot = stream.write_rgba(&frame(n)).unwrap();
            stream.push(slot, n as f64 * 1000. / 60., false).unwrap();
            if n >= 25
                && let Some(mid) = stream.generate(0.5).unwrap()
            {
                let expected = truth(n - 1);
                for (k, (_, region)) in regions.iter().enumerate() {
                    sums[k] += error(&mid, &expected, *region);
                }
                sums[regions.len()] += error(&mid, &expected, (200, 300, 900, 700));
                sums[regions.len() + 1] += error_where(&mid, &expected, &lines);
                sums[regions.len() + 2] += error_where(&mid, &expected, &around);
                counted += 1;
            }
        }
        for (k, sum) in sums.into_iter().enumerate() {
            table[k].push(sum / f64::from(counted.max(1)));
        }
    }
    for (k, row) in table.iter().enumerate() {
        let name = regions.get(k).map_or_else(
            || ["scene alone", "crosshair's lines", "scene in the cross"][k - regions.len()],
            |(name, _)| name,
        );
        println!(
            "{name:<20} {:>10.1} {:>10.1} {:>10.1} {:>10.1}",
            row[0], row[1], row[2], row[3]
        );
    }
}

#[test]
#[ignore = "needs a GPU, the FlyHigh runtime and a captured frame"]
fn a_still_desktop_comes_out_as_it_went_in() {
    const W: usize = 1920;
    const H: usize = 1080;
    let path = std::env::var("FLYHIGHSCALING_RGBA").expect("FLYHIGHSCALING_RGBA");
    let input = std::fs::read(path).unwrap();
    assert_eq!(input.len(), W * H * 4);
    for (name, generation) in [
        (
            "Maximum",
            crate::preferences::Generation {
                quality: crate::preferences::Quality::Maximum,
                ..Default::default()
            },
        ),
        ("Normal", crate::preferences::Generation::default()),
    ] {
        let mut stream = Stream::new(
            runtime(),
            (W as u32, H as u32),
            &generation,
            crate::preferences::Content::Game,
        )
        .unwrap();
        let mut out = None;
        for n in 0..12 {
            let slot = stream.write_rgba(&input).unwrap();
            stream.push(slot, n as f64 * 1000. / 60., false).unwrap();
            if n > 1
                && let Some(frame) = stream.generate(0.5).unwrap()
            {
                out = Some(frame);
            }
        }
        let Some(out) = out else {
            println!("{name}: nothing generated for a still picture (the source shows)");
            continue;
        };
        let compare = |rows: std::ops::Range<usize>| {
            let (mut sum, mut signed, mut count) = (0_f64, 0_f64, 0_f64);
            for y in rows {
                for x in 0..W {
                    let i = (y * W + x) * 4;
                    for c in 0..3 {
                        let (a, b) = (f64::from(input[i + c]), f64::from(out[i + c]));
                        sum += (a - b).abs();
                        signed += b - a;
                        count += 1.;
                    }
                }
            }
            (sum / count, signed / count)
        };
        let (all, all_signed) = compare(0..H);
        let (bar, bar_signed) = compare(H - 48..H);
        println!(
            "{name}: whole frame |diff| {all:.2} (out - in {all_signed:+.2}); taskbar |diff| {bar:.2} (out - in {bar_signed:+.2})"
        );
    }
}

#[test]
#[ignore = "requires the extracted FlyHigh release and a GPU"]
fn in_between_cost_by_factor() {
    use std::time::Instant;
    let runtime = runtime();
    let frame = |n: u32| {
        let mut pixels = vec![30_u8; 1920 * 1080 * 4];
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (y, x) = (i / 1920, (i % 1920) as u32);
            let v = if x.abs_diff(200 + n * 24 % 1500) < 40 {
                220
            } else {
                40 + ((y / 16 + x as usize / 16) % 2 * 40) as u8
            };
            pixel[..3].fill(v);
        }
        pixels
    };
    let frames: Vec<Vec<u8>> = (0..8).map(frame).collect();
    let mut pixels = vec![0_u8; 1920 * 1080 * 4];
    let quality = match std::env::var("FLYHIGHSCALING_BENCH_QUALITY").as_deref() {
        Ok("fast") => crate::preferences::Quality::Fast,
        Ok("maximum") => crate::preferences::Quality::Maximum,
        _ => crate::preferences::Quality::Normal,
    };
    println!("{quality:?}");
    for factor in [2_u32, 4, 8] {
        let mut stream = Stream::new(
            runtime.clone(),
            (1920, 1080),
            &crate::preferences::Generation {
                quality,
                ..Default::default()
            },
            crate::preferences::Content::Game,
        )
        .unwrap();
        let rounds = 40;
        let mut total = 0.0;
        for round in 0..rounds + 3 {
            let slot = stream.write_rgba(&frames[round % 8]).unwrap();
            let started = Instant::now();
            stream.push(slot, round as f64 * 16.7, false).unwrap();
            let mut last = None;
            for i in (1..factor).filter(|_| round > 0) {
                let out = stream.own_output().unwrap();
                let api = stream.api();
                let wrote = unsafe {
                    (api.stream_generate)(
                        stream.handle.as_ptr(),
                        stream.engine(),
                        i as f32 / factor as f32,
                        out,
                    )
                };
                if wrote == 1 {
                    last = Some(out);
                }
            }
            if let Some(out) = last {
                let api = stream.api();
                unsafe {
                    (api.stream_read)(
                        stream.handle.as_ptr(),
                        stream.engine(),
                        out,
                        pixels.as_mut_ptr(),
                        pixels.len(),
                    );
                }
            }
            if round >= 3 {
                total += started.elapsed().as_secs_f64() * 1000.0;
            }
        }
        println!(
            "x{factor} linear_t {}: pair and {} in-betweens with one read {:.2} ms a source frame",
            std::env::var("FLYHIGHSCALING_LINEAR_T").as_deref() != Ok("0"),
            factor - 1,
            total / rounds as f64
        );
    }
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn streams_for_odd_window_sizes() {
    use crate::preferences::Quality;
    let runtime = runtime();
    let sizes = [
        (1920, 1032),
        (1920, 1080),
        (1920, 1017),
        (2560, 1080),
        (2560, 1440),
        (3440, 1440),
        (3840, 1600),
        (3840, 2160),
        (5120, 1440),
        (2560, 1377),
        (1500, 700),
        (1320, 610),
        (1280, 657),
        (1366, 705),
        (1003, 581),
        (777, 431),
    ];
    let mut failed = Vec::new();
    for quality in [Quality::Fast, Quality::Normal, Quality::Maximum] {
        for size in sizes {
            let generation = crate::preferences::Generation {
                quality,
                ..Default::default()
            };
            if let Err(error) = Stream::new(
                runtime.clone(),
                size,
                &generation,
                crate::preferences::Content::Game,
            ) {
                let line = format!("{quality:?} {}x{}: {:#}", size.0, size.1, error);
                println!("{}", line.lines().next().unwrap_or_default());
                failed.push(line);
            }
        }
    }
    assert!(failed.is_empty(), "{} sizes failed", failed.len());
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn video_memory_by_quality_and_size() {
    use crate::preferences::Quality;
    let own = || {
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!(
                "((Get-Counter '\\GPU Process Memory(pid_{}_*)\\Dedicated Usage').CounterSamples | Measure-Object CookedValue -Sum).Sum",
                std::process::id()
            )])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            / 1048576.0
    };
    println!("process before the runtime: {:.1} MB", own());
    let runtime = runtime();
    println!("process with the runtime: {:.1} MB", own());
    for quality in [Quality::Fast, Quality::Normal, Quality::Maximum] {
        for size in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let before: serde_json::Value = serde_json::from_str(&runtime.report()).unwrap();
            let generation = crate::preferences::Generation {
                quality,
                ..Default::default()
            };
            let mut stream = Stream::new(
                runtime.clone(),
                size,
                &generation,
                crate::preferences::Content::Game,
            )
            .unwrap();
            let pixels = vec![60_u8; (size.0 * size.1 * 4) as usize];
            for n in 0..3 {
                let slot = stream.write_rgba(&pixels).unwrap();
                stream.push(slot, f64::from(n) * 16.7, false).unwrap();
                if n > 0 {
                    let _ = stream.generate(0.5).unwrap();
                }
            }
            let after: serde_json::Value = serde_json::from_str(&runtime.report()).unwrap();
            println!(
                "{quality:?} {}x{}: process {:.1} MB engine {}  stream {}",
                size.0,
                size.1,
                own(),
                after["memory"],
                stream.report()
            );
            let _ = before;
        }
    }
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn in_betweens_one_at_a_time_or_queued() {
    use crate::gpu_outputs::Outputs;
    use crate::preferences::Quality;
    use std::time::Instant;
    let runtime = runtime();
    let size = (1920_u32, 1080_u32);
    let frame = |n: u32| {
        let mut pixels = vec![30_u8; (size.0 * size.1 * 4) as usize];
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (y, x) = (i as u32 / size.0, i as u32 % size.0);
            let v = if x.abs_diff(200 + n * 24 % 1500) < 40 {
                220
            } else {
                40 + ((y / 16 + x / 16) % 2 * 40) as u8
            };
            pixel[..3].fill(v);
        }
        pixels
    };
    let frames: Vec<Vec<u8>> = (0..8).map(frame).collect();
    for quality in [Quality::Maximum, Quality::Normal] {
        for factor in [4_u32, 8] {
            for queued in [false, true] {
                let generation = crate::preferences::Generation {
                    quality,
                    ..Default::default()
                };
                let mut stream = Stream::new(
                    runtime.clone(),
                    size,
                    &generation,
                    crate::preferences::Content::Game,
                )
                .unwrap();
                let mut outputs = Outputs::new(&runtime, size, None).unwrap();
                let rounds = 30;
                let (mut pair_ms, mut mids_ms) = (0.0, 0.0);
                for round in 0..rounds + 3 {
                    let slot = stream.write_rgba(&frames[round % 8]).unwrap();
                    outputs.finish().unwrap();
                    let started = Instant::now();
                    stream.push(slot, round as f64 * 16.7, false).unwrap();
                    outputs.finish().unwrap();
                    let paired = started.elapsed();
                    let started = Instant::now();
                    let mut held = Vec::new();
                    let mut marks = Vec::new();
                    for i in (1..factor).filter(|_| round > 0) {
                        let (out, texture) = outputs.take(&mut stream).unwrap().unwrap();
                        assert!(stream.generate_into(i as f32 / factor as f32, out).unwrap());
                        held.push(texture);
                        if queued {
                            marks.push(outputs.mark().unwrap());
                        } else {
                            outputs.finish().unwrap();
                        }
                    }
                    for mark in marks {
                        outputs.wait(mark).unwrap();
                    }
                    if round >= 3 {
                        pair_ms += paired.as_secs_f64() * 1000.0;
                        mids_ms += started.elapsed().as_secs_f64() * 1000.0;
                    }
                }
                let n = rounds as f64;
                println!(
                    "{quality:?} x{factor} {}: pair {:.2} ms, {} in-betweens {:.2} ms ({:.2} each)",
                    if queued { "queued" } else { "one at a time" },
                    pair_ms / n,
                    factor - 1,
                    mids_ms / n,
                    mids_ms / n / f64::from(factor - 1)
                );
            }
        }
    }
}

#[test]
fn the_crosshair_mask_is_a_small_cross_in_the_middle() {
    let mask = crosshair_mask((1920, 1080));
    let at = |x: usize, y: usize| mask[y * 1920 + x] != 0;
    assert!(at(960, 540) && at(960 + 24, 540) && at(960, 540 - 24) && at(960 - 4, 540 + 20));
    assert!(!at(960 + 25, 540) && !at(960, 540 + 25), "past the arms");
    assert!(!at(960 + 10, 540 + 10), "between the arms");
    assert!(!at(960 + 5, 540 + 20), "beside an arm");
    let covered = mask.iter().filter(|&&value| value != 0).count();
    assert_eq!(covered, 2 * 49 * 9 - 9 * 9);
    let large = crosshair_mask((3840, 2160));
    assert!(large[(1080 + 48) * 3840 + 1920] != 0 && large[(1080 + 49) * 3840 + 1920] == 0);
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn pacer_takes_factors_up_to_32() {
    let runtime = runtime();
    for factor in [16, 32] {
        let mut options = runtime.pacer_defaults().unwrap();
        options.mode = 1;
        options.factor = factor;
        options.max_factor = factor;
        options.queue_capacity = 3 * factor;
        options.limit_to_display = 0;
        let mut pacer = Pacer::new(runtime.clone(), &options).unwrap();
        pacer.tick(10.0).unwrap();
        assert_eq!(pacer.options().factor, factor);
        let report: serde_json::Value = serde_json::from_str(&pacer.report()).unwrap();
        assert_eq!(report["mode"]["factor"], factor, "{report}");
    }
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn prints_engine_info() {
    println!("{}", runtime().info);
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn streams_dropped_give_their_memory_back() {
    const SIZE: (u32, u32) = (1920, 1080);
    let imports = std::env::var("FLYHIGHSCALING_LEAK_IMPORTS").as_deref() == Ok("1");
    let outputs = std::env::var("FLYHIGHSCALING_LEAK_OUTPUTS").as_deref() == Ok("1");
    let runtime = runtime();
    let gpu = Gpu::new();
    let frames: Vec<_> = (0..8)
        .map(|_| std::sync::Arc::new(crate::gpu_frames::GpuFrame::new(&gpu.device, SIZE).unwrap()))
        .collect();
    let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter3 = unsafe {
        use windows::core::Interface;
        gpu.device
            .cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>()
            .unwrap()
            .GetAdapter()
            .unwrap()
            .cast()
            .unwrap()
    };
    let memory = || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        let mut info = windows::Win32::Graphics::Dxgi::DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            adapter
                .QueryVideoMemoryInfo(
                    0,
                    windows::Win32::Graphics::Dxgi::DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                    &mut info,
                )
                .unwrap();
        }
        let (ours, all) = crate::resources::latest().map_or((0, 0), |sample| {
            (sample.vram / 1_048_576, sample.vram_all / 1_048_576)
        });
        (ours, all, info.CurrentUsage / 1_048_576)
    };
    let flush = std::env::var("FLYHIGHSCALING_LEAK_NO_FLUSH").as_deref() != Ok("1");
    crate::resources::latest();
    println!(
        "imports {imports}, outputs {outputs}, flush {flush}; before (ours, GPU's, DXGI): {:?} MB",
        memory()
    );
    for round in 1..=6 {
        {
            let _gpu = crate::session::GENERATION.lock();
            let mut stream = Stream::cold(
                runtime.clone(),
                SIZE,
                &Default::default(),
                crate::preferences::Content::Game,
            )
            .unwrap();
            stream.warm_up().unwrap();
            let fresh: Vec<_> = if std::env::var("FLYHIGHSCALING_LEAK_FRESH").as_deref() == Ok("1")
            {
                (0..8)
                    .map(|_| {
                        std::sync::Arc::new(
                            crate::gpu_frames::GpuFrame::new(&gpu.device, SIZE).unwrap(),
                        )
                    })
                    .collect()
            } else {
                frames.clone()
            };
            if imports {
                for frame in &fresh {
                    stream.import_d3d11(frame.handle()).unwrap();
                }
            }
            let _outputs = outputs.then(|| {
                crate::gpu_outputs::Outputs::new(&runtime, SIZE, Some(&gpu.device)).unwrap()
            });
        }
        if flush {
            unsafe {
                gpu.context.ClearState();
                gpu.context.Flush();
            }
        }
        println!("after stream {round}: {:?} MB", memory());
    }
}

#[test]
#[ignore = "needs a GPU and the FlyHigh runtime"]
fn warm_up_slots_in_video_memory() {
    const SIZE: (u32, u32) = (1920, 1080);
    let memory = || {
        std::thread::sleep(std::time::Duration::from_millis(700));
        crate::resources::latest().map_or(0, |sample| sample.vram / 1_048_576)
    };
    crate::resources::latest();
    let runtime = runtime();
    println!("engine: {} MB", memory());
    let _gpu = crate::session::GENERATION.lock();
    for quality in [
        crate::preferences::Quality::Fast,
        crate::preferences::Quality::Normal,
    ] {
        let generation = crate::preferences::Generation {
            quality,
            ..Default::default()
        };
        let mut stream = Stream::cold(
            runtime.clone(),
            SIZE,
            &generation,
            crate::preferences::Content::Game,
        )
        .unwrap();
        println!("{quality:?} cold: {} MB · {}", memory(), stream.report());
        stream.warm_up().unwrap();
        println!("{quality:?} warm: {} MB · {}", memory(), stream.report());
        drop(stream);
        println!("{quality:?} dropped: {} MB", memory());
    }
}

#[test]
#[ignore = "a measurement; needs a GPU and the FlyHigh runtime"]
fn k_auto_by_stream() {
    let runtime = runtime();
    let _gpu = crate::session::GENERATION.lock();
    let pause = std::env::var("FLYHIGHSCALING_K_PAUSE_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .unwrap_or(0);
    for round in 1..=4 {
        std::thread::sleep(std::time::Duration::from_millis(pause));
        let stream = Stream::new(
            runtime.clone(),
            (1920, 1080),
            &Default::default(),
            crate::preferences::Content::Game,
        )
        .unwrap();
        let report: serde_json::Value = serde_json::from_str(&stream.report()).unwrap();
        println!(
            "stream {round}: k {} precise_pair_ms {}",
            report["k"], report["precise_pair_ms"]
        );
    }
}

#[test]
fn auto_adds_the_lighter_model_only_where_the_larger_may_not_fit() {
    use crate::preferences::{Generation, Model, OutputRate, Quality};
    let auto = Generation::default();
    assert_eq!(models((1920, 1080), &auto), [Network::Full, Network::Light]);
    assert_eq!(models((960, 540), &auto), [Network::Full]);
    let fast = Generation {
        quality: Quality::Fast,
        ..auto
    };
    assert_eq!(models((1920, 1080), &fast), [Network::Light]);
    let chosen = Generation {
        model: Model::Full,
        ..auto
    };
    assert_eq!(models((3840, 2160), &chosen), [Network::Full]);
    let warp = Generation {
        rate: OutputRate::Warp,
        ..auto
    };
    assert_eq!(models((1920, 1080), &warp), [Network::Light]);
}

#[test]
fn the_stage_budget_counts_the_frames_the_output_rate_asks_for() {
    use crate::preferences::{Generation, OutputRate};
    let pace = |refresh_hz, source_fps| Pace {
        refresh_hz,
        source_fps,
    };
    let auto = Generation::default();
    assert_eq!(factor(&auto, pace(240, 60.0)), 4);
    assert_eq!(factor(&auto, pace(240, 0.0)), 4, "60 fps until measured");
    assert_eq!(
        factor(&auto, pace(0, 0.0)),
        8,
        "no display rate yet: the ceiling"
    );
    assert_eq!(factor(&auto, pace(500, 30.0)), 8, "at most the ceiling");
    let fixed = Generation {
        rate: OutputRate::Multiplier,
        factor: 3,
        ..auto
    };
    assert_eq!(factor(&fixed, pace(240, 60.0)), 3);
    let fps = Generation {
        rate: OutputRate::Fps,
        fps: 144,
        ..auto
    };
    assert_eq!(factor(&fps, pace(240, 48.0)), 3);
    let display = Generation {
        rate: OutputRate::Display,
        ..auto
    };
    assert_eq!(factor(&display, pace(165, 60.0)), 3);
    assert_eq!(
        factor(&display, pace(120, 144.0)),
        2,
        "the engine refuses 1, and a page that scrolls comes this fast"
    );
    assert_eq!(factor(&auto, pace(120, 100.0)), 2);
    assert_eq!(
        factor(&display, pace(0, 60.0)),
        0,
        "the engine's own default"
    );
}

#[test]
#[ignore = "requires the extracted FlyHigh release"]
fn the_engine_stays_loaded_while_its_windows_close() {
    let root = crate::test_support::engine().root;
    for _ in 0..20 {
        assert!(!adapters(&root).unwrap().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
