#[test]
fn a_one_pixel_change_is_a_new_frame() {
    let previous: std::sync::Arc<[u8]> = vec![30_u8; 1920 * 1080 * 4].into();
    let mut current = previous.to_vec();
    current[1920 * 4 * 700 + 4 * 1300] = 31;
    let current: std::sync::Arc<[u8]> = current.into();
    assert!(*previous != *current);
    let copy: std::sync::Arc<[u8]> = previous.to_vec().into();
    let started = std::time::Instant::now();
    for _ in 0..20 {
        assert!(std::hint::black_box(*previous == *copy));
    }
    println!("full-frame compare {:?}", started.elapsed() / 20);
}

#[test]
fn rules_match_by_executable_or_by_title() {
    use super::{AppRule, exe_name};
    assert_eq!(exe_name(r"e:\games\cs2\game\bin\win64\cs2.exe"), "cs2.exe");
    let any = AppRule::new(r"e:\steamlibrary\cs2.exe", None);
    assert!(any.matches(r"d:\moved\CS2.EXE", "Counter-Strike 2"));
    assert!(!any.matches(r"e:\steamlibrary\csgo.exe", "Counter-Strike 2"));
    let titled = AppRule::new(r"c:\chrome\chrome.exe", Some("  YouTube - Google Chrome "));
    assert!(titled.matches(r"c:\chrome\chrome.exe", "youtube - google chrome"));
    assert!(!titled.matches(r"c:\chrome\chrome.exe", "Gmail - Google Chrome"));
    assert!(!titled.matches(r"c:\other\firefox.exe", "YouTube - Google Chrome"));
    assert_eq!(
        AppRule::new("a.exe", Some("  ")),
        AppRule::new("a.exe", None)
    );
}

#[test]
#[ignore = "captures this machine's monitor"]
fn one_monitor_frame_as_captured() {
    use windows_capture::{
        capture::{Context, GraphicsCaptureApiHandler},
        encoder::ImageFormat,
        frame::Frame,
        graphics_capture_api::InternalCaptureControl,
        monitor::Monitor,
        settings::{
            ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
            MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
        },
    };
    struct Shot(String);
    impl GraphicsCaptureApiHandler for Shot {
        type Flags = String;
        type Error = anyhow::Error;
        fn new(ctx: Context<Self::Flags>) -> anyhow::Result<Self> {
            Ok(Self(ctx.flags))
        }
        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame<'_>,
            control: InternalCaptureControl,
        ) -> anyhow::Result<()> {
            frame.save_as_image(&self.0, ImageFormat::Png)?;
            control.stop();
            Ok(())
        }
    }
    let path = std::env::var("FLYHIGHSCALING_CAPTURE_SHOT").expect("FLYHIGHSCALING_CAPTURE_SHOT");
    let index: usize = std::env::var("FLYHIGHSCALING_CAPTURE_MONITOR")
        .ok()
        .and_then(|index| index.parse().ok())
        .unwrap_or(0);
    let monitor = Monitor::enumerate().unwrap()[index];
    println!("{}", monitor.device_name().unwrap_or_default());
    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        path,
    );
    Shot::start(settings).unwrap();
}

#[test]
fn browsers_and_players_play_video() {
    use super::{Target, is_player, plays_video};
    assert!(is_player(
        r"c:\program files\google\chrome\application\chrome.exe"
    ));
    assert!(is_player(r"D:\Apps\VLC\VLC.EXE"));
    assert!(!is_player(
        r"c:\steam\steamapps\common\counter-strike global offensive\game\bin\win64\cs2.exe"
    ));
    assert!(!plays_video(Target::Monitor(0)));
}

#[test]
#[ignore = "prints this system's capture features"]
fn prints_capture_features() {
    use windows_capture::graphics_capture_api::GraphicsCaptureApi as Api;
    println!(
        "min update interval {:?}, dirty regions {:?}, secondary windows {:?}",
        Api::is_minimum_update_interval_supported(),
        Api::is_dirty_region_supported(),
        Api::is_secondary_windows_supported()
    );
}

#[test]
fn rational_refresh_periods_are_exact() {
    use std::time::Duration;

    use super::rational_period;
    // 59.94/119.88/239.76 Hz panels report these rationals; the
    // integer rate floors them and the pacing grid drifts.
    assert_eq!(
        rational_period(60_000, 1001),
        Some(Duration::from_nanos(16_683_333))
    );
    assert_eq!(
        rational_period(120_000, 1001),
        Some(Duration::from_nanos(8_341_666))
    );
    assert_eq!(
        rational_period(240_000, 1001),
        Some(Duration::from_nanos(4_170_833))
    );
    assert_eq!(
        rational_period(60, 1),
        Some(Duration::from_nanos(16_666_666))
    );
    assert_eq!(rational_period(0, 1001), None);
    assert_eq!(rational_period(60_000, 0), None);
    assert_eq!(rational_period(0, 0), None);
    // Not display modes: 1 Hz, 100 kHz, and the u32 extremes.
    assert_eq!(rational_period(1, 1), None);
    assert_eq!(rational_period(100_000, 1), None);
    assert_eq!(rational_period(u32::MAX, 1), None);
    assert_eq!(rational_period(1, u32::MAX), None);
}

#[test]
fn exact_period_beats_the_integer_clamp() {
    use std::time::Duration;

    use super::period_or;
    let exact = Duration::from_nanos(16_683_333);
    assert_eq!(period_or(Some(exact), 59), exact);
    // Even below the 30 Hz floor: the exact rate is validated.
    assert_eq!(
        period_or(Some(Duration::from_millis(50)), 0),
        Duration::from_millis(50)
    );
    assert_eq!(period_or(None, 60), Duration::from_secs_f64(1.0 / 60.0));
    assert_eq!(period_or(None, 0), Duration::from_secs_f64(1.0 / 30.0));
    assert_eq!(period_or(None, 24), Duration::from_secs_f64(1.0 / 30.0));
}
