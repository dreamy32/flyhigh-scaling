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
        sequence: 3,
    }
}

fn new_frame() -> Moment {
    Moment::Captured {
        what: "new",
        behind_ms: 1.2,
        copy_ms: 0.24,
        sequence: 3,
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
        "10.0,c,new,1.2,0.24,3\n11.0,s,7,0,3.50,1,2.25\n13.0,m,7,0.25,1.50,6.0\n14.0,x,7,0.75\n\
         15.0,p,g,4,0.0,21.4,0.31,4.8,1,3\n27.0,c,new,1.2,0.24,3\n40.0,p,f,4,0.0,21.4,0.31,4.8,1,3\n"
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
fn recordings_started_in_the_same_second_get_folders_of_their_own() {
    let folder = tempfile::tempdir().unwrap();
    let stem = "FlyHighScaling_game_2026-12-21_10-00-00";
    let first = fresh_folder(folder.path(), stem).unwrap();
    let second = fresh_folder(folder.path(), stem).unwrap();
    fs::write(folder.path().join(format!("{stem}_3.zip")), "").unwrap();
    let third = fresh_folder(folder.path(), stem).unwrap();
    let names: Vec<String> = [first, second, third]
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            format!("{stem}.open"),
            format!("{stem}_2.open"),
            format!("{stem}_4.open")
        ]
    );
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

fn log_line(at: u64, event: &str, message: &str) -> String {
    json!({"utc_unix_ms": at, "level": "info", "event": event, "session": null,
        "message": message})
    .to_string()
        + "\n"
}

#[test]
fn the_bundles_log_is_the_last_two_runs() {
    let log = [
        log_line(1, "app.started", "first"),
        log_line(2, "engine.loaded", "first run"),
        log_line(3, "app.started", "second"),
        log_line(4, "engine.loaded", "second run"),
        log_line(5, "app.started", "third"),
    ]
    .concat();
    assert_eq!(
        recent_runs(&log),
        log_line(3, "app.started", "second")
            + &log_line(4, "engine.loaded", "second run")
            + &log_line(5, "app.started", "third")
    );
}

#[test]
fn a_log_without_starts_is_cut_between_lines_and_never_inside_a_character() {
    let log = format!("x{}", format!("{}\n", "ж".repeat(1000)).repeat(100));
    let tail = recent_runs(&log);
    assert!(log.ends_with(tail) && tail.len() <= LOG_TAIL);
    assert!(tail.lines().all(|line| line.chars().count() == 1000));

    let log = format!("{}\n", "ж".repeat(40_000));
    let tail = recent_runs(&log);
    assert!(log.ends_with(tail) && tail.ends_with('\n'));
    assert_eq!(tail.len(), LOG_TAIL - 1);
}

#[test]
fn the_accounts_own_folder_becomes_a_tilde_in_any_spelling() {
    let home = r"C:\Users\Ann";
    for (text, want) in [
        (r"c:\users\ann\game", r"~\game"),
        (r"C:\\USERS\\ANN\\game", r"~\\game"),
        ("C:/Users/Ann/game", "~/game"),
        (r"C:\Users/Ann\\game", r"~\\game"),
        (r"C:\Users\.\Ann\game", r"~\game"),
        (r#""C:\Users\Ann""#, r#""~""#),
        (r"in C:\Users\Ann", "in ~"),
        (r"C:\Users\Ann is full", "~ is full"),
        (r"C:\Users\Ann\game is slow", r"~\game is slow"),
        (r"C:\Users\Ann.", "~."),
    ] {
        assert_eq!(redact(text, home), want, "{text}");
    }
    assert_eq!(redact(r"C:\Users\Ann\game", r"C:\Users\Ann\"), r"~\game");
    assert_eq!(redact("nothing here", home), "nothing here");
}

#[test]
fn an_account_name_of_several_words_goes_whole() {
    for home in [r"C:\Users\John Smith Jr", r"C:\Users\Ann", ""] {
        for (text, want) in [
            (r"C:\Users\John Smith Jr\AppData", r"~\AppData"),
            (r"C:\\Users\\John Smith Jr\\AppData", r"~\\AppData"),
            ("C:/Users/John Smith Jr/AppData", "~/AppData"),
            (r#""C:\Users\John Smith Jr""#, r#""~""#),
            (r"open C:\Users\John Smith Jr", "open ~"),
            (r"C:\Users\JOHNSM~1\AppData", r"~\AppData"),
        ] {
            assert_eq!(redact(text, home), want, "{text} with {home}");
        }
    }
    let home = r"C:\Users\John Smith Jr";
    assert_eq!(redact(r"C:\Users\John Smith Jr is full", home), "~ is full");
}

#[test]
fn other_accounts_folders_go_too_and_shared_ones_stay() {
    let home = r"C:\Users\Ann";
    for (text, want) in [
        (r"C:\Users\Bob\game", r"~\game"),
        (r"D:\Users\Bob\game", r"~\game"),
        (r"C:\Users\Anna\game", r"~\game"),
        (r"C:\Users\Ann.DESKTOP-AB12\game", r"~\game"),
        (r"C:\Users\O'Brien\game", r"~\game"),
        (r"\\DESKTOP-AB12\C$\Users\Bob\game", r"~\game"),
        (r"\\\\DESKTOP-AB12\\C$\\Users\\Bob\\game", r"~\\game"),
        (r"C:\Users\Bob\backup\Users\Alice\game", r"~\backup\~\game"),
        (r"Users\Bob\game", r"~\game"),
        (
            r"C:\Users\Bob\game is slow, see C:\Users\Bob\log",
            r"~\game is slow, see ~\log",
        ),
    ] {
        assert_eq!(redact(text, home), want, "{text}");
    }
    for kept in [
        r"C:\Users\Public\game",
        r"C:\Users\Default\NTUSER.DAT",
        r"C:\Users\Default User\game",
        r"C:\Users\All Users\game",
        r"C:\Users",
        "the users Ann and Bob",
    ] {
        assert_eq!(redact(kept, home), kept);
    }
    assert_eq!(redact(r"C:\Users\Bob\game", ""), r"~\game");
}

#[test]
fn a_folder_named_like_the_account_goes_in_any_path() {
    let home = r"C:\Users\Ann";
    for (text, want) in [
        (r"Z:\Ann\game", r"Z:\~\game"),
        (r"\\server\home\ann\game", r"\\server\home\~\game"),
        (r#""Z:\Ann""#, r#""Z:\~""#),
        (r"..\Ann\game", r"..\~\game"),
        (r"Ann\game", r"~\game"),
        (r"D:\Annual\game", r"D:\Annual\game"),
    ] {
        assert_eq!(redact(text, home), want, "{text}");
    }
    let home = r"D:\Profiles\Ann";
    assert_eq!(redact(r"D:\Profiles\Ann\game", home), r"~\game");
    assert_eq!(redact(r"D:\Profiles\Ann is full", home), "~ is full");
    assert_eq!(
        redact(r"D:\Profiles\Anna\game", home),
        r"D:\Profiles\Anna\game"
    );
}

#[test]
fn names_in_other_alphabets_match_in_any_case() {
    let home = r"C:\Users\Ёжик";
    assert_eq!(redact(r"C:\Users\ЁЖИК\игры", home), r"~\игры");
    assert_eq!(redact(r"D:\ёжик\игры", home), r"D:\~\игры");
    assert_eq!(redact(r"\\сервер\общий\Users\Мария\игры", ""), r"~\игры");
}

fn bundle_inputs() -> BundleInputs {
    BundleInputs {
        settings: json!({"applications": [r"c:\users\ann\games\game.exe"], "record": true}),
        engine: Some("0.26.0".into()),
        engine_error: Some(r"C:\Users\Ann\FlyHighScaling\flyhigh.dll is missing".into()),
        gpu: Some("Some GPU".into()),
        recordings: 1,
    }
}

fn entries(path: &Path) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (entry.name().to_owned(), bytes)
        })
        .collect()
}

#[test]
fn a_bundle_without_a_recording_says_what_is_missing() {
    let base = tempfile::tempdir().unwrap();
    let stamp = "2026-12-21_10-00-00";
    let home = r"C:\Users\Ann";
    let computer = json!({"ram_mb": 16384});
    let made = bundle_in(base.path(), &bundle_inputs(), computer.clone(), stamp, home).unwrap();
    let again = bundle_in(base.path(), &bundle_inputs(), computer, stamp, home).unwrap();
    let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(
        name(&made),
        "FlyHighScaling_diagnostics_2026-12-21_10-00-00.zip"
    );
    assert_eq!(
        name(&again),
        "FlyHighScaling_diagnostics_2026-12-21_10-00-00_2.zip"
    );
    let left: Vec<PathBuf> = fs::read_dir(base.path().join("diagnostics"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(
        left.iter().all(|path| path.extension().unwrap() == "zip"),
        "{left:?}"
    );

    let files = entries(&made);
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["README.txt", "manifest.json", "settings.json"]);
    let manifest: Value = serde_json::from_slice(&files[1].1).unwrap();
    assert_eq!(manifest["app"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest["engine"]["found"], "0.26.0");
    assert_eq!(
        manifest["engine"]["error"],
        r"~\FlyHighScaling\flyhigh.dll is missing"
    );
    assert_eq!(manifest["gpu"], "Some GPU");
    assert_eq!(manifest["computer"]["ram_mb"], 16384);
    let notes = manifest["notes"].to_string();
    assert!(notes.contains("No log yet"), "{notes}");
    assert!(notes.contains("No diagnostics recording"), "{notes}");
    let settings: Value = serde_json::from_slice(&files[2].1).unwrap();
    assert_eq!(settings["applications"], json!(["game.exe"]));
}

#[test]
fn a_bundle_carries_the_last_runs_and_the_newest_recording() {
    let base = tempfile::tempdir().unwrap();
    let home = r"C:\Users\Ann";
    let logs = base.path().join("logs");
    fs::create_dir(&logs).unwrap();
    fs::write(
        logs.join("previous.jsonl"),
        log_line(1, "app.started", "old run") + &log_line(2, "engine.loaded", "old detail"),
    )
    .unwrap();
    fs::write(
        logs.join("flyhighscaling.jsonl"),
        [
            log_line(10, "app.started", "middle run"),
            log_line(11, "engine.loaded", r"C:\Users\Ann\app\flyhigh"),
            log_line(20, "app.started", "this run"),
        ]
        .concat(),
    )
    .unwrap();
    let recordings = base.path().join("recordings");
    fs::create_dir_all(recordings.join("FlyHighScaling_video_now.open")).unwrap();
    for (name, second) in [("older", 1_000), ("newer", 2_000)] {
        let path = recordings.join(format!("FlyHighScaling_game_{name}.zip"));
        let files = [
            ("session.json", r#"{"home": "C:\\Users\\Ann\\game"}"#),
            ("seconds.csv", "s,captured\n0,60\n"),
            ("frames-0000.csv", "10.0,c,new,1.2,0.24\n"),
            ("notes.txt", "C:\\Users\\Ann"),
        ]
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()));
        zipped(&path, &files).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(second))
            .unwrap();
    }

    let made = bundle_in(base.path(), &bundle_inputs(), json!({}), "now", home).unwrap();
    let files = entries(&made);
    let file = |wanted: &str| {
        files
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, bytes)| bytes.clone())
            .unwrap_or_else(|| panic!("{wanted} missing"))
    };
    let log = String::from_utf8(file("logs/flyhighscaling.jsonl")).unwrap();
    assert!(
        log.contains("middle run") && log.contains("this run"),
        "{log}"
    );
    assert!(!log.contains("old run") && !log.contains("Ann"), "{log}");
    assert!(log.contains(r"~\\app\\flyhigh"), "{log}");

    let nested = made.with_extension("nested");
    fs::write(&nested, file("recording/FlyHighScaling_game_newer.zip")).unwrap();
    let recording = entries(&nested);
    let names: Vec<&str> = recording.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["session.json", "seconds.csv", "frames-0000.csv"]);
    assert_eq!(recording[0].1, br#"{"home": "~\\game"}"#);
    assert_eq!(recording[1].1, b"s,captured\n0,60\n");

    let manifest: Value = serde_json::from_slice(&file("manifest.json")).unwrap();
    let notes = manifest["notes"].to_string();
    assert!(
        notes.contains("FlyHighScaling_video_now.open was still being written"),
        "{notes}"
    );
    assert!(!notes.contains("No diagnostics recording"), "{notes}");
}

#[test]
fn a_bundle_carries_as_many_recordings_as_asked_and_fit() {
    let base = tempfile::tempdir().unwrap();
    let recordings = base.path().join("recordings");
    fs::create_dir_all(&recordings).unwrap();
    let save = |name: &str, second, bytes: &[u8]| {
        let path = recordings.join(format!("{name}.zip"));
        zipped(&path, &[("seconds.csv".to_owned(), bytes.to_vec())]).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(second))
            .unwrap();
    };
    let carried = |recordings, stamp: &str| {
        let inputs = BundleInputs {
            recordings,
            ..bundle_inputs()
        };
        let made = bundle_in(base.path(), &inputs, json!({}), stamp, "").unwrap();
        let files = entries(&made);
        let names: Vec<String> = files
            .iter()
            .filter_map(|(name, _)| name.strip_prefix("recording/"))
            .map(str::to_owned)
            .collect();
        (names, String::from_utf8(files[1].1.clone()).unwrap())
    };
    for (second, name) in [(1, "a"), (2, "b"), (3, "c"), (4, "d")] {
        save(name, second, b"s,captured\n0,60\n");
    }
    assert_eq!(carried(1, "one").0, ["d.zip"]);
    assert_eq!(carried(3, "three").0, ["d.zip", "c.zip", "b.zip"]);
    assert_eq!(carried(9, "all").0, ["d.zip", "c.zip", "b.zip", "a.zip"]);

    let mut state = 1_u32;
    let noise: Vec<u8> = (0..BUNDLE_BYTES + 1_000_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    save("large", 3, &noise);
    let (names, manifest) = carried(3, "large");
    assert_eq!(names, ["d.zip", "c.zip"]);
    assert!(manifest.contains("large.zip is not in here"), "{manifest}");
}

#[test]
fn bundle_settings_name_programs_by_file_only() {
    let dell = r"\\?\DISPLAY#DEL41A8#5&2f0b&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    let acer = r"\\?\DISPLAY#ACI27A1#5&1a2b&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    let settings = sanitized_settings(&json!({
        "applications": [r"c:\users\ann\games\game.exe", r"d:\video\player.exe", r"e:\other\game.exe"],
        "rates": {
            r"c:\users\ann\games\game.exe": "display",
            format!("monitor:{dell}"): {"fixed": 2},
            format!("monitor:{acer}"): "warp",
        },
        "matching": {r"c:\users\ann\games\game.exe": {"by": "title", "title": "A chat with Bob"}},
        "monitors": [dell, acer],
        "gpu": "10de:2684",
        "record": true,
    }));
    assert_eq!(
        settings,
        json!({
            "applications": ["game.exe", "player.exe"],
            "rates": {"game.exe": "display", "monitor 1": "warp", "monitor 2": {"fixed": 2}},
            "matching": {"game.exe": {"by": "title"}},
            "monitors": 2,
            "gpu": "10de:2684",
            "record": true,
        })
    );
}

#[test]
fn only_the_newest_bundles_are_kept() {
    let base = tempfile::tempdir().unwrap();
    for second in 0..BUNDLES + 2 {
        let stamp = format!("2026-12-21_10-00-{second:02}");
        bundle_in(base.path(), &bundle_inputs(), json!({}), &stamp, "").unwrap();
    }
    let kept: Vec<String> = saved(&base.path().join("diagnostics"))
        .iter()
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept.len(), BUNDLES);
    assert_eq!(kept[0], "FlyHighScaling_diagnostics_2026-12-21_10-00-02");
}
