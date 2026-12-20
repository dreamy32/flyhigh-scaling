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

fn bundle_inputs() -> BundleInputs {
    BundleInputs {
        settings: json!({
            "applications": [
                r"C:\Users\Someone\Games\game.exe",
                r"D:\Elsewhere\game.exe",
                r"C:\Users\Someone\Tools\video.exe",
            ],
            "matching": {
                r"C:\Users\Someone\Games\game.exe": {
                    "by": "title",
                    "title": "A Secret Window Title",
                },
            },
            "rates": {r"C:\Users\Someone\Games\game.exe": "auto"},
            "gpu": "10de:2684",
            "monitors": ["monitor:DISPLAY1"],
            "record": true,
        }),
        engine_installed: Some("0.24.0".into()),
        engine_error: Some(r"missing from C:\Users\Someone\app\flyhigh".into()),
        gpu_setting: None,
        gpu_name: Some("Fake GPU".into()),
        record: true,
    }
}

fn make_bundle(base: &Path, stamp: &str) -> PathBuf {
    bundle_in(
        base,
        &bundle_inputs(),
        json!({"ram_mb": 16384, "windows": "11 26100.1"}),
        stamp,
        r"C:\Users\Someone",
    )
    .unwrap()
}

fn bundle_entries(path: &Path) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut file = archive.by_index(index).unwrap();
            let name = file.name().to_owned();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            (name, bytes)
        })
        .collect()
}

fn bundle_entry<'a>(entries: &'a [(String, Vec<u8>)], name: &str) -> &'a [u8] {
    entries
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, bytes)| bytes.as_slice())
        .unwrap_or_else(|| {
            panic!(
                "no {name} in {:?}",
                entries.iter().map(|(n, _)| n).collect::<Vec<_>>()
            )
        })
}

fn bundle_json(entries: &[(String, Vec<u8>)], name: &str) -> Value {
    serde_json::from_slice(bundle_entry(entries, name)).unwrap()
}

#[test]
fn a_bundle_without_a_recording_says_what_is_missing() {
    let base = tempfile::tempdir().unwrap();
    let made = make_bundle(base.path(), "2026-12-20_04-59-50");
    assert_eq!(
        made,
        base.path()
            .join("diagnostics")
            .join("FlyHighScaling_diagnostics_2026-12-20_04-59-50.zip")
    );
    // A second bundle in the same second does not replace the first.
    let again = make_bundle(base.path(), "2026-12-20_04-59-50");
    assert!(again.ends_with("FlyHighScaling_diagnostics_2026-12-20_04-59-50_2.zip"));
    assert!(made.exists() && again.exists());

    let entries = bundle_entries(&made);
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["manifest.json", "README.txt", "settings.json"]);
    let readme = String::from_utf8_lossy(bundle_entry(&entries, "README.txt"));
    assert!(
        readme.contains("No picture, no sound and no key presses"),
        "{readme}"
    );
    assert!(
        readme.contains("Attach this zip to your GitHub issue"),
        "{readme}"
    );

    let manifest = bundle_json(&entries, "manifest.json");
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["created_local"], "2026-12-20_04-59-50");
    assert!(manifest["created_unix_ms"].as_u64().unwrap() > 0);
    assert_eq!(manifest["app"]["name"], "FlyHighScaling");
    assert_eq!(manifest["app"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        manifest["engine"]["expected"],
        crate::framegen::FLYHIGH_VERSION
    );
    assert_eq!(manifest["engine"]["installed"], "0.24.0");
    assert_eq!(manifest["engine"]["error"], r"missing from ~\app\flyhigh");
    assert_eq!(manifest["record_diagnostics"], true);
    assert_eq!(manifest["selected_gpu"]["setting"], "automatic");
    assert_eq!(manifest["selected_gpu"]["name"], "Fake GPU");
    assert_eq!(manifest["computer"]["ram_mb"], 16384);
    let notes = manifest["notes"].to_string();
    assert!(notes.contains("No diagnostics recording yet"), "{notes}");
    assert!(notes.contains("No log file was found"), "{notes}");
    assert!(notes.contains("No measured GPU costs yet"), "{notes}");
    let files = manifest["files"].as_array().unwrap();
    let included = |path: &str| {
        files
            .iter()
            .find(|file| file["path"] == path)
            .unwrap_or_else(|| panic!("{path} not in inventory {files:?}"))["included"]
            .clone()
    };
    assert_eq!(included("manifest.json"), true);
    assert_eq!(included("settings.json"), true);
    assert_eq!(included("recording/"), false);
    assert_eq!(included("logs/flyhighscaling.jsonl"), false);
    assert_eq!(included("gpu-costs.json"), false);
}

#[test]
fn a_bundle_carries_the_logs_and_the_newest_recording() {
    let base = tempfile::tempdir().unwrap();
    let logs = base.path().join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("flyhighscaling.jsonl"),
        "{\"event\":\"app.started\"}\n{\"event\":\"engine.loaded\",\"message\":\"C:\\\\Users\\\\Someone\\\\app\"}\n",
    )
    .unwrap();
    fs::write(
        logs.join("previous.jsonl"),
        "{\"event\":\"app.started\"}\n{\"event\":\"old.run\"}\n{\"event\":\"app.started\"}\n{\"event\":\"middle.run\"}\n",
    )
    .unwrap();
    fs::write(base.path().join("gpu-costs.json"), "{\"10de:2684\":{}}").unwrap();

    let recordings = base.path().join("recordings");
    fs::create_dir_all(&recordings).unwrap();
    let recording = recordings.join("FlyHighScaling_game_2026-12-20_04-00-00.zip");
    {
        let mut archive = zip::ZipWriter::new(BufWriter::new(File::create(&recording).unwrap()));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("session.json", options).unwrap();
        archive
            .write_all(br#"{"session": 1, "where": "C:\\Users\\Someone\\game"}"#)
            .unwrap();
        archive.start_file("seconds.csv", options).unwrap();
        archive.write_all(b"s,captured\n0,60\n").unwrap();
        archive.finish().unwrap().flush().unwrap();
    }
    // A recording still being written rides along as a note only.
    fs::create_dir(recordings.join("FlyHighScaling_video_now.open")).unwrap();

    let made = make_bundle(base.path(), "2026-12-20_05-00-00");
    let entries = bundle_entries(&made);
    let log = String::from_utf8_lossy(bundle_entry(&entries, "logs/flyhighscaling.jsonl"));
    assert!(log.contains(r"~\\app") && !log.contains("Someone"), "{log}");
    // Only the last two runs of the app: the older run in the
    // previous log is not months of history riding along.
    assert!(!log.contains("old.run"), "{log}");
    assert!(log.contains("middle.run"), "{log}");
    assert_eq!(log.matches("app.started").count(), 2, "{log}");
    // The nested recording is rebuilt with its entries redacted,
    // never nested as it was: its own session.json held the home
    // path in the clear.
    let nested_path = base.path().join("nested.zip");
    fs::write(
        &nested_path,
        bundle_entry(
            &entries,
            "recording/FlyHighScaling_game_2026-12-20_04-00-00.zip",
        ),
    )
    .unwrap();
    let nested = bundle_entries(&nested_path);
    let nested_session = String::from_utf8_lossy(bundle_entry(&nested, "session.json"));
    assert!(
        nested_session.contains(r"~\\game") && !nested_session.contains("Someone"),
        "{nested_session}"
    );
    assert_eq!(bundle_entry(&nested, "seconds.csv"), b"s,captured\n0,60\n");
    let session = String::from_utf8_lossy(bundle_entry(&entries, "recording/session.json"));
    assert!(
        session.contains(r"~\\game") && !session.contains("Someone"),
        "{session}"
    );
    assert!(bundle_entry(&entries, "gpu-costs.json").starts_with(b"{"));

    let manifest = bundle_json(&entries, "manifest.json");
    let notes = manifest["notes"].to_string();
    assert!(notes.contains("still being written"), "{notes}");
    assert!(notes.contains("FlyHighScaling_video_now.open"), "{notes}");
    assert!(!notes.contains("No diagnostics recording"), "{notes}");
    let files = manifest["files"].as_array().unwrap();
    assert!(
        files.iter().any(|file| {
            file["path"] == "recording/FlyHighScaling_game_2026-12-20_04-00-00.zip"
                && file["included"] == true
                && file["bytes"].as_u64().unwrap() > 0
        }),
        "{files:?}"
    );
}

#[test]
fn bundle_settings_keep_no_paths_or_window_titles() {
    let settings = sanitized_settings(&bundle_inputs().settings);
    let text = settings.to_string();
    assert!(!text.contains("Someone"), "{text}");
    assert!(!text.contains(r"C:\"), "{text}");
    assert!(!text.contains("Secret Window Title"), "{text}");
    assert!(settings["matching"]["game.exe"].get("title").is_none());
    // The same program from two folders is one entry once paths go.
    assert_eq!(settings["applications"], json!(["game.exe", "video.exe"]));
    assert_eq!(settings["matching"]["game.exe"]["by"], "title");
    assert_eq!(settings["rates"]["game.exe"], "auto");
    // Things that are not paths stay exactly as stored.
    assert_eq!(settings["gpu"], "10de:2684");
    // Monitor device ids are stable identifiers; only the count goes.
    assert_eq!(settings["monitors"], json!(1));
    assert_eq!(settings["record"], true);
}

#[test]
fn only_the_newest_bundles_are_kept() {
    let base = tempfile::tempdir().unwrap();
    for index in 0..BUNDLES + 2 {
        let made = make_bundle(base.path(), &format!("2026-12-20_05-00-{index:02}"));
        let at = UNIX_EPOCH + Duration::from_secs(1_000 + index as u64);
        File::options()
            .write(true)
            .open(made)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }
    let kept = saved(&base.path().join("diagnostics"));
    assert_eq!(kept.len(), BUNDLES);
    let names: Vec<String> = kept
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names.first().unwrap(),
        "FlyHighScaling_diagnostics_2026-12-20_05-00-02.zip"
    );
    assert_eq!(
        names.last().unwrap(),
        "FlyHighScaling_diagnostics_2026-12-20_05-00-06.zip"
    );
    // No half-written bundles are left behind.
    assert_eq!(
        fs::read_dir(base.path().join("diagnostics"))
            .unwrap()
            .count(),
        BUNDLES
    );
}

#[test]
fn redaction_is_case_insensitive_and_stops_at_component_boundaries() {
    let home = r"C:\Users\Ann";
    assert_eq!(redact(r"c:\users\ann\game", home), r"~\game");
    assert_eq!(redact(r"C:\\USERS\\ANN\\game", home), r"~\\game");
    assert_eq!(redact("C:/Users/Ann/game", home), "~/game");
    assert_eq!(redact(r#""C:\Users\Ann""#, home), r#""~""#);
    assert_eq!(redact("nothing here", ""), "nothing here");
    assert_eq!(redact(r"C:\Users\Ann\game", "C:\\Users\\Ann\\"), r"~\game");
}

#[test]
fn redaction_covers_other_accounts_and_spellings() {
    let home = r"C:\Users\Alexander";
    for (text, want) in [
        // 8.3 name, another account, a renamed profile.
        (r"C:\Users\ALEXAN~1\game", r"~\game"),
        (r"C:\Users\Bob\game", r"~\game"),
        (r"C:\Users\Alexander.DESKTOP-AB12\game", r"~\game"),
        (r"D:\Users\Bob\game", r"~\game"),
        // UNC, with the host name.
        (r"\\DESKTOP-AB12\C$\Users\Alexander\game", r"~\game"),
        (r"\\server\home\Alexander\game", r"~\game"),
        // Mixed and doubled separators, JSON spellings.
        (r"C:\Users/Alexander\game", r"~\game"),
        ("C:/Users\\Alexander/game", "~/game"),
        (r"C:\Users\\Alexander\game", r"~\game"),
        (r#""C:\\Users\\Alexander\\game""#, r#""~\\game""#),
        // Dot components and relative paths.
        (r"C:\Users\.\Alexander\game", r"~\game"),
        (r"Users\Alexander\game", r"~\game"),
        (r"..\Alexander\game", r"~\game"),
        (r"Z:\Alexander\game", r"~\game"),
        // Shared profiles are not an account.
        (r"C:\Users\Public\game", r"C:\Users\Public\game"),
        (r"C:\Users\Default\game", r"C:\Users\Default\game"),
        // Prose is not a path.
        ("the users Alexander and Bob", "the users Alexander and Bob"),
    ] {
        assert_eq!(redact(text, home), want, "{text}");
    }
    // An empty USERPROFILE does not turn redaction off.
    assert_eq!(redact(r"C:\Users\Bob\game", ""), r"~\game");
    // A profile outside \Users\, and a name with a space.
    assert_eq!(
        redact(r"D:\Profiles\Ann\game", r"D:\Profiles\Ann"),
        r"~\game"
    );
    assert_eq!(
        redact(r"C:\Users\Ann Smith\game", r"C:\Users\Ann Smith"),
        r"~\game"
    );
    // A backup of another profile inside this one, an apostrophe
    // in the account name, a lone component with a space or at the
    // end of a quoted path.
    assert_eq!(
        redact(r"C:\Users\Bob\backup\Users\Alice\game", home),
        r"~\backup\~\game"
    );
    assert_eq!(redact(r"C:\Users\O'Brien\game", home), r"~\game");
    assert_eq!(
        redact(r"Z:\Ann Smith\game", r"C:\Users\Ann Smith"),
        r"~\game"
    );
    assert_eq!(redact(r#""Z:\Alexander""#, home), r#""~""#);
}
