use super::*;

#[test]
fn neighboring_video_and_game_have_independent_event_trains() {
    let mut events = vec![[0; 4]; CELLS];
    let times = (0..60).map(|i| i * SECOND / 60).collect::<Vec<_>>();
    for t in 0..60 {
        for y in 2..7 {
            for x in 2..12 {
                if (x < 7 && matches!(t % 5, 0 | 3)) || (x >= 7 && t % 2 == 0) {
                    events[y * COLS + x][0] |= 1 << t;
                }
            }
        }
        events[0][0] |= 1 << t;
    }
    let zones = components(&events, &times);
    assert_eq!(zones.len(), 2);
    assert_eq!((zones[0].rect.right, zones[1].rect.left), (7, 7));
    assert!((zones[0].changes_hz - 24.).abs() < 0.5);
    assert!((zones[1].changes_hz - 30.).abs() < 0.1);
}

#[test]
fn monitor_240hz_reports_90_changes_once_per_second() {
    let mut detector = Detector::default();
    let dark: Arc<[u8]> = vec![0; (SAMPLE_SIZE.0 * SAMPLE_SIZE.1 * 4) as usize].into();
    let bright: Arc<[u8]> = vec![22; dark.len()].into();
    let mut reports = Vec::new();
    for tick in 0..=480 {
        let frame = Sample {
            gpu: true,
            pts: tick * SECOND / 240,
            captured: Instant::now(),
            size: (3840, 2160),
            pixels: if (tick * 90 / 240) % 2 == 0 {
                dark.clone()
            } else {
                bright.clone()
            },
        };
        if let Some(r) = detector.observe(&frame) {
            reports.push(r);
        }
    }
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[1].sampled_hz, 240.);
    assert_eq!(reports[1].zones.len(), 1);
    assert!((reports[1].zones[0].changes_hz - 90.).abs() < 1.);
}

#[test]
fn phase_separates_touching_regions_even_when_their_rates_match() {
    let times = (0..60).map(|i| i * SECOND / 60).collect::<Vec<_>>();
    let mut events = vec![[0; 4]; CELLS];
    let alternating = (0..60).step_by(2).fold(0u128, |mask, i| mask | (1 << i));
    for y in 1..4 {
        for x in 1..7 {
            events[y * COLS + x][0] = if x < 4 { alternating } else { alternating << 1 };
        }
    }
    let zones = components(&events, &times);
    assert_eq!(zones.len(), 2);
    assert!(zones.iter().all(|z| (z.changes_hz - 30.).abs() < 0.1));
    assert_eq!(zones[0].rect.right, zones[1].rect.left);
}

#[test]
fn dark_changes_accumulate_and_static_content_releases_the_zone() {
    let mut detector = Detector::default();
    let size = (128u32, 72u32);
    let mut reports = Vec::new();
    for i in 0..=48 {
        let mut bytes = vec![0; (size.0 * size.1 * 4) as usize];
        for line in bytes.chunks_exact_mut(size.0 as usize * 4) {
            line[..size.0 as usize * 2].fill(i.min(32) as u8);
        }
        let frame = Sample {
            gpu: false,
            pts: i * SECOND / 16,
            size,
            pixels: bytes.into(),
            captured: Instant::now(),
        };
        if let Some(report) = detector.observe(&frame) {
            reports.push(report);
        }
    }
    assert_eq!(reports.len(), 3);
    assert!(reports[0].zones.is_empty());
    assert_eq!(
        reports[1].zones[0].rect,
        GridRect {
            left: 0,
            top: 0,
            right: 16,
            bottom: 18
        }
    );
    assert_eq!(reports[1].zones[0].changes_hz, 8.);
    assert!(reports[2].zones.is_empty());
    let sample = |size, pts| Sample {
        gpu: false,
        pts,
        size,
        pixels: Arc::new([]),
        captured: Instant::now(),
    };
    let last = detector.last;
    assert_eq!(detector.follows(&sample(size, last + 1)), Follows::Next);
    assert_eq!(detector.follows(&sample(size, last)), Follows::Behind);
    assert_eq!(detector.follows(&sample(size, last - 1)), Follows::Behind);
    assert_eq!(
        detector.follows(&sample((256, 144), last + 1)),
        Follows::Break("size")
    );
    assert!(matches!(
        detector.follows(&sample(size, last + 2 * SECOND)),
        Follows::Break(_)
    ));
    assert!(matches!(
        detector.follows(&sample(size, last - 2 * SECOND)),
        Follows::Break(_)
    ));
}

#[test]
#[ignore = "a measurement"]
fn a_second_of_samples_costs_this_much() {
    let mut detector = Detector::default();
    let pictures = [0_u8, 22].map(|value| -> Arc<[u8]> {
        vec![value; (SAMPLE_SIZE.0 * SAMPLE_SIZE.1 * 4) as usize].into()
    });
    let start = Instant::now();
    let seconds = 20;
    let mut reports = 0;
    for tick in 0..=240 * seconds {
        let frame = Sample {
            gpu: true,
            pts: tick * SECOND / 240,
            captured: Instant::now(),
            size: (1920, 1080),
            pixels: pictures[(tick % 2) as usize].clone(),
        };
        reports += u32::from(detector.observe(&frame).is_some());
    }
    let ms = start.elapsed().as_secs_f64() * 1000. / seconds as f64;
    println!("{ms:.2} ms of CPU a second of capture, {reports} reports");
}
