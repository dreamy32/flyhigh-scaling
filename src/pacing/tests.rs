use std::sync::Arc;

use super::*;
use crate::session::Pixels;

fn auto_around(fps: f64, hold: bool) -> (usize, f64) {
    const TICK_MS: f64 = 1000.0 / 240.0;
    const SECONDS: f64 = 60.0;
    let runtime = crate::test_support::runtime();
    let mut options = runtime.pacer_defaults();
    options.low_latency = 1;
    options.max_factor = 8;
    let mut playback = Playback::new(Pacer::new(runtime, &options).unwrap(), false, true);
    let start = Instant::now();
    let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
    let pixels = Pixels::Cpu(Arc::from([0_u8; 4]));
    let picture = |ms: f64| Picture {
        sequence: 0,
        width: 1,
        height: 1,
        arrived: at(ms),
        pixels: pixels.clone(),
        held: None,
    };
    let mut seed = 7_u64;
    let mut random = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / (1_u64 << 31) as f64
    };
    let mut jobs: VecDeque<(f64, f64, Option<Request>)> = VecDeque::new();
    let (mut wander, mut next_frame, mut factor) = (0.0, 5.0, 0);
    let (mut switches, mut shown) = (0, 0);
    for tick in 1..(SECONDS * 240.0) as usize {
        let now = tick as f64 * TICK_MS;
        while jobs.front().is_some_and(|job| job.0 <= now) {
            let (done, cost, request) = jobs.pop_front().unwrap();
            let cost = Duration::from_secs_f64(cost / 1000.0);
            match request {
                Some(request) => playback
                    .answer(at(done), &request, Some(picture(done)), cost)
                    .unwrap(),
                None => playback.pair_cost(at(done), cost).unwrap(),
            }
        }
        let mut work = Vec::new();
        if next_frame <= now {
            while next_frame <= now {
                wander = 0.97 * wander + (random() - 0.5) * 14.0;
                next_frame += 1000.0 / (fps + wander) * (0.85 + 0.35 * random());
            }
            let refresh_hz = if hold { 240 } else { 0 };
            let (id, requests, wants_pair) = playback
                .source(at(now), picture(now), at(now), 0, Some(12.0), 0, refresh_hz)
                .unwrap();
            work.extend(requests.into_iter().map(Some));
            playback.pushed(id);
            if wants_pair {
                work.push(None);
                playback.pair_ready(at(now)).unwrap();
            }
        }
        shown += usize::from(playback.tick(at(now)).unwrap().is_some());
        work.extend(playback.take().into_iter().map(Some));
        for request in work {
            let cost = if request.is_some() { 1.6 } else { 4.5 } * (0.85 + 0.4 * random());
            let begins = jobs.back().map_or(now, |job| job.0.max(now));
            jobs.push_back((begins + cost, cost, request));
        }
        let before = std::mem::replace(&mut factor, playback.last.factor);
        switches += usize::from(now > 5000.0 && (before == 1) != (factor == 1));
    }
    (switches, shown as f64 / SECONDS)
}

#[test]
#[ignore = "needs the FlyHigh runtime"]
fn auto_does_not_go_off_and_on_around_half_the_refresh_rate() {
    for fps in [105.0, 115.0, 125.0] {
        let (capped, capped_shown) = auto_around(fps, false);
        let (held, held_shown) = auto_around(fps, true);
        println!(
            "{fps} fps: off and on {capped} times a minute, {capped_shown:.0} shown; \
             x2 held: {held} times, {held_shown:.0} shown"
        );
        assert!(capped >= 10, "FlyHigh no longer does it: {capped}");
        assert!(held <= 2, "{held}");
        assert!(held_shown > capped_shown);
    }
}

#[test]
fn a_rate_on_the_line_does_not_flip_the_slow_spread() {
    let mut slow = false;
    let mut flips = 0;
    for n in 0..200 {
        let now = is_slow(slow, 20.0 + if n % 2 == 0 { 0.9 } else { -0.9 });
        flips += u32::from(now != slow);
        slow = now;
    }
    assert!(slow && flips == 1, "{flips} flips");
    assert!(!is_slow(slow, 1000. / 60.));
    assert!(is_slow(false, 1000. / 30.));
}
