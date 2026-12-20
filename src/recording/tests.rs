use super::*;

fn shown(generated: bool, fallback: bool) -> Moment {
    Moment::Shown {
        generated,
        fresh: true,
        factor: 4,
        fallback,
        late_ms: 0.,
        age_ms: 21.4,
        draw_ms: 0.31,
        sequence: 9,
    }
}

fn new_frame() -> Moment {
    Moment::Captured {
        what: "new",
        behind_ms: 1.2,
        copy_ms: 0.24,
        sequence: 9,
    }
}

#[test]
fn a_second_counts_its_moments_and_the_longest_waits() {
    let mut second = Second::default();
    let mut last = Last {
        lag_ms: 4.8,
        way: Some(1),
        ..Last::default()
    };
    let mut lines = String::new();
    for (at, moment) in [
        (10., new_frame()),
        (
            11.,
            Moment::Source {
                id: 7,
                kind: 0,
                motion: Some(3.5),
                skipped: 1,
                pair_ms: Some(2.25),
            },
        ),
        (
            13.,
            Moment::Made {
                id: 7,
                t: 0.25,
                cost_ms: 1.5,
                left_ms: 6.,
            },
        ),
        (14., Moment::Skipped { id: 7, t: 0.75 }),
        (15., shown(true, false)),
        (27., new_frame()),
        (40., shown(false, true)),
    ] {
        second.add(&mut last, at, moment, &mut lines);
    }
    assert_eq!(
        lines,
        "10.0,c,new,1.2,0.24,9\n11.0,s,7,0,3.50,1,2.25\n13.0,m,7,0.25,1.50,6.0\n14.0,x,7,0.75\n\
         15.0,p,g,4,0.0,21.4,0.31,4.8,1,9\n27.0,c,new,1.2,0.24,9\n40.0,p,f,4,0.0,21.4,0.31,4.8,1,9\n"
    );
    assert_eq!((second.new, second.made, second.skipped), (2, 1, 1));
    assert_eq!(
        (second.shown, second.generated, second.fallbacks),
        (2, 1, 1)
    );
    assert_eq!((second.longest_new, second.longest_shown), (17., 25.));
    let mut next = Second::default();
    next.add(&mut last, 1040., shown(false, false), &mut lines);
    assert_eq!(next.longest_shown, 1000.);
}

#[test]
fn the_newest_frames_are_kept_and_one_file_is_made() {
    record_a_game(4);
    record_a_game(16);
}

fn record_a_game(factor: u32) {
    let folder = tempfile::tempdir().unwrap();
    let open = folder.path().join("FlyHighScaling_game_now.open");
    fs::create_dir(&open).unwrap();
    fs::write(
        open.join("session.json"),
        r#"{"session": 1, "started_unix_ms": 5}"#,
    )
    .unwrap();
    let mut frames = Frames::open(&open).unwrap();
    let (mut second, mut last) = (Second::default(), Last::default());
    let mut seed = 1_u32;
    let mut noise = |most: f32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        most * (seed >> 16) as f32 / 65_536.
    };
    let rate = 60 * factor;
    for tick in 0..(CHUNKS as u32 + 3) * 60 * rate {
        let at = (f64::from(tick) + f64::from(noise(0.3))) * 1000. / f64::from(rate);
        last.lag_ms = 4.5 + noise(0.8);
        last.way = Some(1);
        let mut moments = vec![Moment::Shown {
            generated: tick % factor != 0,
            fresh: true,
            factor,
            fallback: false,
            late_ms: noise(2.),
            age_ms: 20. + noise(6.),
            draw_ms: 0.2 + noise(0.2),
            sequence: u64::from(tick / factor),
        }];
        if tick % factor == 0 {
            moments.push(Moment::Captured {
                what: "new",
                behind_ms: noise(3.),
                copy_ms: noise(0.5),
                sequence: u64::from(tick / factor),
            });
            moments.push(Moment::Source {
                id: tick / factor,
                kind: 0,
                motion: Some(f64::from(noise(30.))),
                skipped: 0,
                pair_ms: Some(2. + noise(1.)),
            });
            for part in 1..factor {
                moments.push(Moment::Made {
                    id: tick / factor,
                    t: part as f32 / factor as f32,
                    cost_ms: 1. + noise(1.),
                    left_ms: noise(9.),
                });
            }
        }
        for moment in moments {
            let mut line = String::new();
            second.add(&mut last, at, moment, &mut line);
            frames.write(at, &line).unwrap();
        }
    }
    frames.file.flush().unwrap();
    drop(frames);
    let packed = pack(&open, true).unwrap().unwrap();
    assert!(!open.exists());
    assert_eq!(saved(folder.path()), [packed.clone()]);
    let size = fs::metadata(&packed).unwrap().len();
    println!("{} KB", size >> 10);
    assert!(size < 10_000_000, "{size}");
    let mut archive = zip::ZipArchive::new(File::open(&packed).unwrap()).unwrap();
    let names: Vec<String> = archive.file_names().map(str::to_owned).collect();
    assert!(names.contains(&"session.json".into()) && names.contains(&"log.jsonl".into()));
    let kept: Vec<&String> = names
        .iter()
        .filter(|name| name.contains("frames"))
        .collect();
    assert!(kept.len() <= CHUNKS, "{kept:?}");
    let newest = kept.iter().max().unwrap();
    let text = std::io::read_to_string(archive.by_name(newest).unwrap()).unwrap();
    assert!(text.starts_with("# ms since the start"));
    let last = text.lines().last().unwrap().split(',').next().unwrap();
    assert!(last.parse::<f64>().unwrap() > (CHUNKS as f64 + 3.) * 60_000. - 100.);
}

#[test]
fn a_short_recording_is_dropped_and_old_ones_go() {
    let folder = tempfile::tempdir().unwrap();
    let open = |name: &str| {
        let open = folder.path().join(format!("{name}.{OPEN}"));
        fs::create_dir(&open).unwrap();
        fs::write(open.join("session.json"), "{}").unwrap();
        open
    };
    assert_eq!(pack(&open("short"), false).unwrap(), None);
    let empty = open("empty");
    fs::remove_file(empty.join("session.json")).unwrap();
    assert_eq!(pack(&empty, true).unwrap(), None);
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);

    for index in 0..KEEP + 2 {
        let packed = pack(&open(&format!("{index:02}")), true).unwrap().unwrap();
        let at = UNIX_EPOCH + Duration::from_secs(1_000 + index as u64);
        let file = File::options().write(true).open(packed).unwrap();
        file.set_modified(at).unwrap();
    }
    let names: Vec<String> = saved(folder.path())
        .iter()
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), KEEP);
    assert_eq!((names[0].as_str(), names[KEEP - 1].as_str()), ("02", "11"));
}

#[test]
fn the_log_is_the_sessions_own_without_the_accounts_name() {
    let line = |at: u64, event: &str, session: Option<u64>, message: &str| {
        json!({"utc_unix_ms": at, "level": "info", "event": event, "session": session,
            "message": message})
        .to_string()
            + "\n"
    };
    let log = [
        line(1, "app.started", None, "before"),
        line(2, "session.started", Some(2), "another run's"),
        line(10, "app.started", None, "0.2.0"),
        line(11, "engine.loaded", None, r"C:\Users\Someone\app\flyhigh"),
        line(12, "session.started", Some(1), "another game"),
        line(20, "session.started", Some(2), "this one"),
        line(90, "app.started", None, "after"),
        line(91, "session.started", Some(2), "a later run's"),
    ]
    .concat();
    let lines = session_lines(&log, 2, 20, r"C:\Users\Someone");
    assert_eq!(lines.lines().count(), 3, "{lines}");
    assert!(lines.contains("this one") && lines.contains("0.2.0"));
    assert!(lines.contains(r"~\\app\\flyhigh") && !lines.contains("Someone"));
}

#[test]
fn the_computer_is_described() {
    let facts = computer::facts();
    assert!(facts["ram_mb"].as_u64().unwrap() > 0, "{facts}");
    assert!(
        facts["windows"]
            .as_str()
            .unwrap()
            .contains(char::is_numeric)
    );
    assert_eq!(computer::local_time().len(), 19);
    let mut cpu = computer::Cpu::start();
    thread::sleep(Duration::from_millis(100));
    let (own, all) = cpu.load();
    assert!((0. ..=1.).contains(&own) && (0. ..=1.).contains(&all));
}
