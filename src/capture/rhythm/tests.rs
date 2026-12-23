use super::*;

fn play(frames_ms: &[f64], until_ms: f64) -> (usize, usize) {
    let start = Instant::now();
    let mut rhythm = Rhythm::default();
    let (mut seen, mut found, mut compared) = (0, 0, 0);
    let mut at = 0.0;
    while at < until_ms {
        let now = start + Duration::from_secs_f64(at / 1000.0);
        if !rhythm.rests(now) {
            compared += 1;
            let shown = frames_ms.iter().filter(|&&frame| frame <= at).count();
            if shown > seen {
                seen = shown;
                found += 1;
                rhythm.new_frame(now);
            } else {
                rhythm.repeat();
            }
        }
        at += 1000.0 / 240.0;
    }
    (found, compared)
}

fn steady(fps: f64, from_ms: f64, until_ms: f64) -> Vec<f64> {
    let step = 1000.0 / fps;
    (0..)
        .map(|n| from_ms + step * f64::from(n))
        .take_while(|at| *at < until_ms - 5.0)
        .collect()
}

#[test]
fn a_steady_game_loses_no_frame_and_is_compared_less() {
    for fps in [30.0, 45.0, 60.0, 80.0] {
        let frames = steady(fps, 1.0, 4000.0);
        let (found, compared) = play(&frames, 4000.0);
        assert_eq!(found, frames.len(), "{fps} fps");
        assert!(compared < 720, "{fps} fps: {compared} of 960");
    }
}

#[test]
fn a_game_as_fast_as_the_display_is_compared_every_time() {
    let frames = steady(240.0, 1.0, 1000.0);
    assert!(play(&frames, 1000.0).0 >= frames.len() - 1);
}

#[test]
fn a_game_that_speeds_up_loses_few_frames() {
    for (slow, fast) in [(30.0, 60.0), (40.0, 120.0), (30.0, 200.0)] {
        let mut frames = steady(slow, 1.0, 1000.0);
        frames.extend(steady(fast, 1001.0, 3000.0));
        let (found, _) = play(&frames, 3000.0);
        assert!(
            found + 8 >= frames.len(),
            "{slow} to {fast}: {found} of {}",
            frames.len()
        );
    }
}
