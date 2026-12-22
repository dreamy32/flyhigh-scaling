use super::*;

const GAME: GridRect = GridRect {
    left: 0,
    top: 0,
    right: 32,
    bottom: 17,
};

fn cells(rect: GridRect) -> Changed {
    let mut changed = [0; ROWS];
    for row in &mut changed[rect.top..rect.bottom] {
        for column in rect.left..rect.right {
            *row |= 1 << column;
        }
    }
    changed
}

fn taskbar() -> Changed {
    let mut changed = [0; ROWS];
    changed[17] = 0b111 << 14;
    changed
}

fn following(zone: GridRect) -> SourceClock {
    let mut clock = SourceClock::default();
    clock.zones([zone].into_iter());
    clock
}

fn frames_a_second(clock: &mut SourceClock, what: impl Fn(usize) -> Changed) -> f64 {
    let mut since = [0; ROWS];
    let mut frames = 0;
    for n in 0..2400 {
        for (row, new) in since.iter_mut().zip(what(n)) {
            *row |= new;
        }
        if since != [0; ROWS] && clock.frame(n as f64 * 1000. / 240., &since) {
            frames += 1;
            since = [0; ROWS];
        }
    }
    f64::from(frames) / 10.
}

fn either(a: Changed, b: Changed) -> Changed {
    std::array::from_fn(|row| a[row] | b[row])
}

#[test]
fn a_taskbar_at_120_hz_does_not_speed_up_a_30_fps_game() {
    let screen = |n: usize| {
        let game = if n % 8 == 0 { cells(GAME) } else { [0; ROWS] };
        either(game, if n % 2 == 0 { taskbar() } else { [0; ROWS] })
    };
    let all = frames_a_second(&mut SourceClock::default(), screen);
    assert!(all > 115., "without a zone every change counts: {all}");
    let game = frames_a_second(&mut following(GAME), screen);
    assert!((29. ..=31.).contains(&game), "{game} frames a second");
}

#[test]
fn a_game_standing_still_keeps_its_frames() {
    let weapon = cells(GridRect {
        left: 20,
        top: 12,
        right: 24,
        bottom: 15,
    });
    let fps = frames_a_second(&mut following(GAME), |n| {
        if n % 4 == 0 { weapon } else { [0; ROWS] }
    });
    assert!((59. ..=61.).contains(&fps), "{fps}");
}

#[test]
fn a_caret_over_the_game_is_not_its_frame_and_a_paused_game_lets_everything_through() {
    let mut caret = [0; ROWS];
    caret[5] = 1 << 3;
    let mut clock = following(GAME);
    assert!(clock.frame(0., &cells(GAME)));
    assert!(!clock.frame(10., &caret));
    assert!(!clock.frame(90., &taskbar()));
    assert!(clock.frame(110., &taskbar()), "the game stands still");
    assert!(clock.frame(114., &taskbar()), "at the rest's own rate");
    assert!(clock.frame(300., &cells(GAME)));
    assert!(!clock.frame(304., &taskbar()), "until it moves again");
}

#[test]
fn the_largest_zone_is_followed_without_jumping_between_two() {
    let video = GridRect {
        left: 20,
        top: 2,
        right: 31,
        bottom: 9,
    };
    let mut clock = SourceClock::default();
    clock.zones([video].into_iter());
    assert_eq!(clock.zone, Some(video));
    clock.zones([GAME, video].into_iter());
    assert_eq!(clock.zone, Some(GAME), "much larger: at once");
    for _ in 0..2 {
        clock.zones([video].into_iter());
        assert_eq!(clock.zone, Some(GAME), "a still moment in the game");
    }
    clock.zones([video].into_iter());
    assert_eq!(clock.zone, Some(video), "gone for three reports");
    clock.zones(std::iter::empty());
    assert_eq!(clock.zone, Some(video));
}

const SPINNER: GridRect = GridRect {
    left: 2,
    top: 3,
    right: 7,
    bottom: 6,
};

fn dragged(n: usize) -> Changed {
    let left = 8 + n / 240 % 10;
    cells(GridRect {
        left,
        top: 6,
        right: left + 9,
        bottom: 12,
    })
}

#[test]
fn a_small_animation_does_not_hold_back_a_dragged_window() {
    let fps = frames_a_second(&mut following(SPINNER), |n| {
        let spinner = if n % 30 == 0 {
            cells(SPINNER)
        } else {
            [0; ROWS]
        };
        either(spinner, if n % 2 == 0 { dragged(n) } else { [0; ROWS] })
    });
    assert!(fps > 115., "{fps}");
}

#[test]
fn a_video_does_not_hold_back_a_window_dragged_beside_it() {
    let video = GridRect {
        left: 0,
        top: 0,
        right: 16,
        bottom: 9,
    };
    let fps = frames_a_second(&mut following(video), |n| {
        let playing = if n % 10 == 0 { cells(video) } else { [0; ROWS] };
        either(playing, if n % 2 == 0 { dragged(n) } else { [0; ROWS] })
    });
    assert!(fps > 115., "{fps}");
}

#[test]
fn a_zone_that_is_gone_is_no_longer_waited_for() {
    let mut clock = following(GAME);
    for _ in 0..GONE_AFTER {
        clock.zones(std::iter::empty());
    }
    assert_eq!(clock.zone, None);
    assert!(clock.frame(0., &taskbar()) && clock.frame(4., &taskbar()));
}
