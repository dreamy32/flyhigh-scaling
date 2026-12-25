use super::*;
#[test]
fn a_damaged_file_is_preserved_and_the_next_edit_is_saved() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("settings.json");
    fs::write(&path, b"{bad")?;
    let prefs = Preferences {
        debug: true,
        ..Preferences::default()
    };
    prefs.save(&Preferences::default(), &path)?;
    assert_eq!(Preferences::read(&path)?, prefs);
    let backup = fs::read_dir(temp.path())?
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("settings-damaged-")
        })
        .unwrap();
    assert_eq!(fs::read(backup.path())?, b"{bad");
    Ok(())
}
#[test]
fn settings_survive_restart_and_concurrent_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    fs::write(&path, r#"{"preview":true}"#)?;
    let base = Preferences::read(&path)?;
    let mut a = base.clone();
    a.mode = Mode::Monitors;
    a.monitors.insert("monitor-interface".into());
    a.page = Some(Page::Settings);
    a.generation.rate = OutputRate::Fps;
    a.generation.fps = 240;
    a.save(&base, &path)?;
    let mut b = base.clone();
    b.applications.insert("d:\\games\\game.exe".into());
    b.rates
        .insert("d:\\games\\game.exe".into(), AppRate::Fps(90));
    b.debug = true;
    b.save(&base, &path)?;
    let restored = Preferences::read(&path)?;
    assert!(restored.debug && restored.preview);
    assert_eq!(restored.monitors, a.monitors);
    assert_eq!(restored.applications, b.applications);
    assert_eq!(restored.rates, b.rates);
    let game = restored.generation_for("d:\\games\\game.exe");
    assert_eq!((game.rate, game.fps), (OutputRate::Fps, 90));
    assert_eq!(restored.generation_for("other.exe").rate, OutputRate::Fps);
    assert_eq!(restored.page, a.page);
    assert_eq!(restored.generation, a.generation);
    assert_eq!(restored.mode, Mode::Monitors);
    let mut removed = restored.clone();
    removed.monitors.clear();
    removed.save(&restored, &path)?;
    assert!(Preferences::read(&path)?.monitors.is_empty());
    Ok(())
}

#[test]
fn unknown_application_rate_is_dropped() {
    let prefs: Preferences = serde_json::from_str(
        r#"{"rates": {"old.exe": "auto", "new.exe": {"fps": 90}}, "debug": true}"#,
    )
    .unwrap();
    assert!(prefs.debug);
    assert_eq!(
        prefs.rates,
        HashMap::from([("new.exe".to_owned(), AppRate::Fps(90))])
    );
}

#[test]
fn only_pacer_settings_change_live() {
    let auto = Generation::default();
    let live = [
        Generation {
            rate: OutputRate::Multiplier,
            factor: 3,
            ..auto
        },
        Generation {
            rate: OutputRate::Fps,
            fps: 90,
            ..auto
        },
        Generation {
            max_factor: 4,
            limit_to_display: false,
            ..auto
        },
        Generation {
            gpu_limit: 50,
            ..auto
        },
        Generation {
            even_pacing: true,
            ..auto
        },
    ];
    for to in live {
        assert!(auto.live_change(&to), "{to:?}");
    }
    let restart = [
        Generation {
            rate: OutputRate::Warp,
            ..auto
        },
        Generation {
            quality: Quality::Fast,
            ..auto
        },
        Generation {
            static_frames: 4,
            ..auto
        },
        Generation {
            content: Content::Video,
            ..auto
        },
        Generation {
            camera_warp: true,
            ..auto
        },
        Generation {
            model: Model::Light,
            ..auto
        },
        Generation {
            gpu_limit: 20,
            ..auto
        },
    ];
    for to in restart {
        assert!(!auto.live_change(&to), "{to:?}");
    }
    let warp = restart[0];
    assert!(!warp.live_change(&auto));
}

#[test]
fn a_low_gpu_limit_leaves_the_network_less_time() {
    let at = |gpu_limit| {
        Generation {
            gpu_limit,
            ..Generation::default()
        }
        .stage_budget_ms()
    };
    assert_eq!((at(0), at(90), at(40)), (6., 6., 6.));
    assert!((at(30) - 5.).abs() < 1e-9 && (at(10) - 5. / 3.).abs() < 1e-9);
}

#[test]
fn settings_from_before_flyhighfg2_take_its_defaults() {
    let prefs: Preferences =
        serde_json::from_str(r#"{"generation": {"quality": "maximum", "repair": "safe"}}"#)
            .unwrap();
    let g = prefs.generation;
    assert_eq!((g.model, g.blend), (Model::Auto, Blend::Regions));
    assert_eq!(g.motion_path, MotionPath::Auto);
    assert!(g.pin_hud && !g.mouse_path);
    let stored = serde_json::to_value(Generation {
        model: Model::Light,
        ..g
    })
    .unwrap();
    assert_eq!(stored["model"], "flyhighfg2s");
    assert_eq!(
        serde_json::from_value::<Generation>(stored).unwrap().model,
        Model::Light
    );
    assert_eq!(serde_json::to_value(Model::First).unwrap(), "flyhighfg");
}

#[test]
fn settings_from_before_quality_and_protection_delay_load_their_defaults() {
    let prefs: Preferences =
        serde_json::from_str(r#"{"generation": {"rate": "fps", "fps": 90, "static_frames": 0}}"#)
            .unwrap();
    let g = prefs.generation;
    assert_eq!(
        (g.rate, g.fps, g.quality),
        (OutputRate::Fps, 90, Quality::Normal)
    );
    assert_eq!(g.clamped().static_frames, 1);
    assert_eq!(Preferences::default().generation.static_frames, 8);
}

#[test]
fn settings_from_before_the_warp_field_of_view_take_flyhighs_106_degrees() {
    let prefs: Preferences =
        serde_json::from_str(r#"{"generation": {"camera_warp": true, "quality": "maximum"}}"#)
            .unwrap();
    let g = prefs.generation;
    assert_eq!((g.warp_fov, g.quality), (106, Quality::Maximum));
    let wide = Generation { warp_fov: 400, ..g };
    assert_eq!(wide.clamped().warp_fov, 170);
}

#[test]
fn matching_and_the_theme_survive_a_restart() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    fs::write(&path, r#"{"applications": ["e:\\games\\cs2.exe"]}"#)?;
    let base = Preferences::read(&path)?;
    assert!(base.matching.is_empty());
    assert_eq!(base.rules(), vec![AppRule::new("e:\\games\\cs2.exe", None)]);
    let mut changed = base.clone();
    changed.appearance = Appearance::Dark;
    changed.gpu = Some("10de:2803".into());
    assert!(changed.add_application("C:\\Chrome\\chrome.exe", Some("YouTube")));
    changed
        .matching
        .get_mut("c:\\chrome\\chrome.exe")
        .unwrap()
        .by = MatchBy::Title;
    changed.save(&base, &path)?;
    let restored = Preferences::read(&path)?;
    assert_eq!(restored.appearance, Appearance::Dark);
    assert_eq!(restored.gpu.as_deref(), Some("10de:2803"));
    assert_eq!(restored.matching, changed.matching);
    assert!(
        restored
            .rule("c:\\chrome\\chrome.exe")
            .matches("c:\\chrome\\chrome.exe", "youtube")
    );
    assert!(
        !restored
            .rule("c:\\chrome\\chrome.exe")
            .matches("c:\\chrome\\chrome.exe", "Gmail")
    );
    Ok(())
}

#[test]
fn an_executable_is_added_once() {
    let mut prefs = Preferences::default();
    assert!(prefs.add_application("E:\\Steam\\cs2.exe", None));
    assert!(!prefs.add_application("d:\\other\\CS2.exe", Some("Counter-Strike 2")));
    assert_eq!(prefs.applications.len(), 1);
    assert!(prefs.matching.is_empty());
}

#[test]
fn spread_is_auto_by_default_and_follows_polling() {
    let mut generation = Generation::default();
    assert_eq!(generation.spread, 0);
    assert_eq!(
        (generation.spread(true), generation.spread(false)),
        (0.5, 1.0)
    );
    generation.spread = 75;
    assert_eq!(
        (generation.spread(true), generation.spread(false)),
        (0.75, 0.75)
    );
    generation.spread = 10;
    assert_eq!(generation.clamped().spread, 25);
    generation.spread = 300;
    assert_eq!(generation.clamped().spread, 100);
    assert!(Generation::default().live_change(&Generation {
        spread: 50,
        ..Generation::default()
    }));
}

#[test]
fn settings_from_before_flyhigh_0_15_take_realtime_priority_and_auto_spread() {
    let prefs: Preferences =
        serde_json::from_str(r#"{"generation": {"rate": "fps", "fps": 90, "gpu_realtime": true}}"#)
            .unwrap();
    assert_eq!(prefs.generation.gpu_priority, GpuPriority::Realtime);
    assert_eq!(prefs.generation.fps, 90);
    assert_eq!(prefs.generation.spread, 0);
}

#[test]
fn presets_set_the_whole_page_and_any_change_to_it_is_custom() {
    assert_eq!(Preset::of(&Generation::default()), Some(Preset::Default));
    for preset in Preset::ALL {
        let mut generation = Generation {
            content: Content::Video,
            camera_warp: true,
            warp_fov: 120,
            video_only: true,
            fps: 90,
            ..Generation::default()
        };
        assert_eq!(Preset::of(&generation), None);
        preset.apply(&mut generation);
        assert_eq!(Preset::of(&generation), Some(preset), "{preset:?}");
        assert_eq!(
            (generation.content, generation.camera_warp),
            (Content::Auto, true)
        );
        assert_eq!((generation.warp_fov, generation.fps), (120, 90));
        assert!(generation.video_only);
        let changes: [(&str, fn(&mut Generation)); 16] = [
            ("content", |g| g.content = Content::Game),
            ("model", |g| g.model = Model::First),
            ("render scale", |g| g.render_scale = 50),
            ("rate", |g| g.rate = OutputRate::Display),
            ("gpu limit", |g| g.gpu_limit = 40),
            ("blend", |g| g.blend = Blend::Soft),
            ("motion path", |g| g.motion_path = MotionPath::Straight),
            ("repair", |g| g.repair = Repair::Strong),
            ("gpu priority", |g| g.gpu_priority = GpuPriority::Normal),
            ("cap", |g| g.limit_to_display = false),
            ("spread", |g| g.spread = 25),
            ("even pacing", |g| g.even_pacing = !g.even_pacing),
            ("static frames", |g| g.static_frames = 16),
            ("static", |g| g.keep_static = false),
            ("crosshair", |g| g.protect_crosshair = false),
            ("pin", |g| g.pin_hud = false),
        ];
        for (name, change) in changes {
            let mut changed = generation;
            change(&mut changed);
            assert_eq!(Preset::of(&changed), None, "{preset:?}, {name}");
        }
    }
    let set = |preset: Preset| {
        let mut generation = Generation::default();
        preset.apply(&mut generation);
        (
            generation.quality,
            generation.rate,
            generation.spread,
            generation.even_pacing,
        )
    };
    assert_eq!(
        set(Preset::LowestLatency),
        (Quality::Fast, OutputRate::Auto, 50, false)
    );
    let mut lowest = Generation::default();
    Preset::LowestLatency.apply(&mut lowest);
    assert_eq!(lowest.max_factor, 2);
    assert_eq!(
        set(Preset::Balanced),
        (Quality::Normal, OutputRate::Auto, 100, true)
    );
    assert_eq!(
        set(Preset::MaximumQuality),
        (Quality::Maximum, OutputRate::Auto, 100, true)
    );
}

#[test]
fn video_only_is_off_until_it_is_turned_on() -> Result<()> {
    assert!(!Generation::default().video_only);
    let older: Preferences = serde_json::from_str(r#"{"generation":{"content":"auto"}}"#)?;
    assert!(!older.generation.video_only);
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    let mut prefs = older.clone();
    prefs.generation.video_only = true;
    prefs.save(&older, &path)?;
    let restored = Preferences::read(&path)?;
    assert!(restored.generation.video_only);
    assert!(restored.generation_for("d:\\browser.exe").video_only);
    Ok(())
}

#[test]
fn borders_are_off_until_they_are_turned_on() -> Result<()> {
    let older: Preferences = serde_json::from_str("{}")?;
    assert!(!older.show_borders);
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    let on = Preferences {
        show_borders: true,
        ..older.clone()
    };
    on.save(&older, &path)?;
    assert!(Preferences::read(&path)?.show_borders);
    Ok(())
}

#[test]
fn a_preset_keeps_warp_only() {
    for preset in Preset::ALL {
        let mut generation = Generation {
            rate: OutputRate::Warp,
            ..Generation::default()
        };
        preset.apply(&mut generation);
        assert_eq!(generation.rate, OutputRate::Warp, "{preset:?}");
        assert_eq!(Preset::of(&generation), Some(preset), "{preset:?}");
    }
}

#[test]
fn factors_go_to_x32_by_ones_then_by_stops() {
    let up = |from| Generation::step_factor(from, true);
    let down = |from| Generation::step_factor(from, false);
    assert_eq!(
        (up(2), up(7), up(8), up(10), up(24), up(32)),
        (Some(3), Some(8), Some(10), Some(12), Some(32), None)
    );
    assert_eq!(
        (down(32), down(10), down(8), down(3), down(2)),
        (Some(24), Some(8), Some(7), Some(2), None)
    );
    assert_eq!((up(9), down(9)), (Some(10), Some(8)));
    let generation = Generation {
        max_factor: 40,
        ..Generation::default()
    };
    assert_eq!(generation.clamped().max_factor, 32);
    assert_eq!(
        Generation {
            max_factor: 16,
            factor: 2,
            ..Generation::default()
        }
        .factor_ceiling(),
        16
    );
}

#[test]
fn an_applications_own_settings_replace_settings_one_by_one() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    let base = Preferences::default();
    let mut prefs = base.clone();
    let game = "d:\\games\\game.exe";
    prefs.applications.insert(game.into());
    prefs.app_settings.insert(
        game.into(),
        AppSettings {
            quality: Some(Quality::Fast),
            render_scale: Some(50),
            protect_crosshair: Some(true),
            gpu_limit: Some(50),
            ..AppSettings::default()
        },
    );
    prefs.rates.insert(game.into(), AppRate::Fixed(4));
    prefs.save(&base, &path)?;
    let restored = Preferences::read(&path)?;
    assert_eq!(restored.app_settings, prefs.app_settings);
    let own = restored.generation_for(game);
    assert_eq!(
        (
            own.quality,
            own.render_scale,
            own.protect_crosshair,
            own.gpu_limit
        ),
        (Quality::Fast, 50, true, 50)
    );
    assert_eq!((own.rate, own.factor), (OutputRate::Multiplier, 4));
    assert_eq!((own.content, own.camera_warp), (Content::Auto, false));
    assert_eq!(restored.generation_for("other.exe"), Generation::default());
    let stored: Preferences = serde_json::from_str(
        r#"{"app_settings": {"old.exe": {"quality": "ultra"}, "new.exe": {"gpu_limit": 70}}}"#,
    )?;
    assert_eq!(
        stored.app_settings,
        HashMap::from([(
            "new.exe".to_owned(),
            AppSettings {
                gpu_limit: Some(70),
                ..AppSettings::default()
            }
        )])
    );
    Ok(())
}

#[test]
fn the_former_priorities_read_as_realtime_and_normal() {
    let read = |priority: &str| {
        let text = format!(r#"{{"generation": {{"gpu_priority": "{priority}"}}}}"#);
        serde_json::from_str::<Preferences>(&text)
            .unwrap()
            .generation
            .gpu_priority
    };
    assert_eq!(read("auto"), GpuPriority::Realtime);
    assert_eq!(read("realtime"), GpuPriority::Realtime);
    assert_eq!(read("high"), GpuPriority::Normal);
    assert_eq!(read("normal"), GpuPriority::Normal);
}

#[test]
fn the_discord_status_is_on_until_it_is_turned_off() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("settings.json");
    let base: Preferences = serde_json::from_str("{}")?;
    assert!(!base.hide_discord);
    let mut prefs = base.clone();
    prefs.hide_discord = true;
    prefs.save(&base, &path)?;
    assert!(Preferences::read(&path)?.hide_discord);
    Ok(())
}

#[test]
fn a_capture_that_has_to_tell_what_is_painted_starts_anew() {
    let (off, on) = (
        Generation::default(),
        Generation {
            video_only: true,
            ..Generation::default()
        },
    );
    assert!(!off.live_change(&on) && !off.rebuild_change(&on));
    assert!(!on.live_change(&off) && !on.rebuild_change(&off));
    let quality = Generation {
        content: Content::Game,
        ..off
    };
    assert!(off.rebuild_change(&quality));
}

#[test]
fn the_smoothness_line_is_off_until_it_is_turned_on() -> Result<()> {
    let older: Preferences = serde_json::from_str(r#"{"hud":{"size":125}}"#)?;
    assert_eq!((older.hud.size, older.hud.motion), (125, false));
    Ok(())
}
