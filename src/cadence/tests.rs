use super::*;

const REFRESH: f64 = 1000.0 / 240.0;

fn on_refreshes(made: impl IntoIterator<Item = f64>) -> Vec<f64> {
    made.into_iter()
        .map(|ms| (ms / REFRESH).ceil() * REFRESH)
        .collect()
}

fn even(period: f64, count: usize) -> impl Iterator<Item = f64> {
    (0..count).map(move |n| 1000.3 + n as f64 * period)
}

fn shown(cadence: &mut Cadence, arrivals: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let holds: Vec<f64> = arrivals.iter().map(|&ms| cadence.hold(ms)).collect();
    let shown = arrivals.iter().zip(&holds).map(|(a, h)| a + h).collect();
    (shown, holds)
}

fn step_range(times: &[f64]) -> (f64, f64) {
    let steps = times.windows(2).map(|pair| pair[1] - pair[0]);
    steps.fold((f64::MAX, f64::MIN), |(low, high), step| {
        (low.min(step), high.max(step))
    })
}

#[test]
fn a_capped_game_lands_on_an_even_grid() {
    let arrivals = on_refreshes(even(15.8, 400));
    let (shown, holds) = shown(&mut Cadence::default(), &arrivals);
    let (low, high) = step_range(&arrivals[200..]);
    assert!(high - low > 4.0, "{low}..{high}");
    let (low, high) = step_range(&shown[200..]);
    assert!(high - low < 1.2, "shown {low}..{high}");
    assert!(holds.iter().all(|&hold| (0.0..=REFRESH).contains(&hold)));
    let mean = holds[200..].iter().sum::<f64>() / 200.0;
    assert!(mean < 2.5, "mean hold {mean}");
}

#[test]
fn nothing_waits_while_it_learns() {
    let arrivals = on_refreshes(even(15.8, WARM - 1));
    let (_, holds) = shown(&mut Cadence::default(), &arrivals);
    assert!(holds.iter().all(|&hold| hold == 0.0));
}

#[test]
fn a_late_frame_is_not_waited_for_and_the_grid_stays() {
    let mut made: Vec<f64> = even(15.8, 400).collect();
    made[300] += 5.0;
    let arrivals = on_refreshes(made);
    let (shown, holds) = shown(&mut Cadence::default(), &arrivals);
    assert_eq!(holds[300], 0.0);
    let (low, high) = step_range(&shown[302..]);
    assert!(high - low < 1.2, "after the late frame {low}..{high}");
}

#[test]
fn a_missed_frame_keeps_the_grid() {
    let made: Vec<f64> = even(15.8, 400)
        .enumerate()
        .filter(|&(n, _)| n != 300)
        .map(|(_, ms)| ms)
        .collect();
    let arrivals = on_refreshes(made);
    let (shown, _) = shown(&mut Cadence::default(), &arrivals);
    let (low, high) = step_range(&shown[300..]);
    assert!(high - low < 1.2, "after the gap {low}..{high}");
}

#[test]
fn a_game_with_varying_frame_times_is_left_alone() {
    let mut seed = 7_u32;
    let mut at = 1000.0;
    let made: Vec<f64> = (0..400)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            at += 10.0 + f64::from(seed >> 8) / f64::from(1_u32 << 24) * 15.0;
            at
        })
        .collect();
    let (_, holds) = shown(&mut Cadence::default(), &on_refreshes(made));
    assert!(holds.iter().all(|&hold| hold == 0.0));
}

#[test]
fn a_pause_starts_over() {
    let mut made: Vec<f64> = even(15.8, 200).collect();
    made.extend(even(15.8, 200).map(|ms| ms + 200.0 * 15.8 + 400.0));
    let mut cadence = Cadence::default();
    let (_, holds) = shown(&mut cadence, &on_refreshes(made));
    assert!(holds[200..200 + WARM - 1].iter().all(|&hold| hold == 0.0));
    assert!(holds[300..].iter().any(|&hold| hold > 0.0));
}
