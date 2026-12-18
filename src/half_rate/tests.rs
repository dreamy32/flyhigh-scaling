use super::*;

fn play(half: &mut HalfRate, now: &mut f64, fps: f64, refresh_hz: f64, work_ms: f64) -> bool {
    let mut held = false;
    for _ in 0..(1.5 * fps) as usize {
        *now += 1000.0 / fps;
        held = half.frame(*now, refresh_hz, work_ms);
    }
    held
}

#[test]
fn x2_is_held_across_half_the_refresh_rate() {
    let (mut half, mut now) = (HalfRate::default(), 0.0);
    assert!(!play(&mut half, &mut now, 60.0, 240.0, 6.0));
    assert!(play(&mut half, &mut now, 100.0, 240.0, 6.0));
    for fps in [112.0, 120.0, 130.0, 118.0, 90.0, 125.0] {
        assert!(play(&mut half, &mut now, fps, 240.0, 6.0), "{fps} fps");
    }
    assert!(!play(&mut half, &mut now, 75.0, 240.0, 6.0));
}

#[test]
fn a_game_near_the_refresh_rate_is_left_to_the_cap() {
    let (mut half, mut now) = (HalfRate::default(), 0.0);
    assert!(play(&mut half, &mut now, 120.0, 240.0, 3.0));
    assert!(!play(&mut half, &mut now, 220.0, 240.0, 3.0));
    assert!(!play(&mut half, &mut now, 30.0, 60.0, 3.0), "60 Hz");
}

#[test]
fn work_past_the_game_s_frame_time_is_not_held() {
    let (mut half, mut now) = (HalfRate::default(), 0.0);
    assert!(!play(&mut half, &mut now, 120.0, 240.0, 9.0));
    assert!(play(&mut half, &mut now, 120.0, 240.0, 6.5));
    assert!(play(&mut half, &mut now, 120.0, 240.0, 8.5));
    assert!(!play(&mut half, &mut now, 120.0, 240.0, 11.0));
}

#[test]
fn a_pause_does_not_count_as_a_slow_game() {
    let (mut half, mut now) = (HalfRate::default(), 0.0);
    assert!(play(&mut half, &mut now, 120.0, 240.0, 5.0));
    now += 3000.0;
    assert!(half.frame(now, 240.0, 5.0));
}
