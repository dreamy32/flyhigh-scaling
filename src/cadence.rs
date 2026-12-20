use std::collections::VecDeque;

const WINDOW: usize = 120;
const WARM: usize = 24;
const SAME_MS: f64 = 0.5;
const STALL_MS: f64 = 250.0;
const ENVELOPE: f64 = 0.9;
// Even pacing is an opt-in smoothness trade: the hold must be able to
// reach a full refresh quantum or the grid it exists to make breaks
// (cadence tests). Latency modes do not enable it.
const MAX_HOLD_MS: f64 = 6.0;
const MAX_HOLD_SHARE: f64 = 0.35;
const MAX_SPREAD_SHARE: f64 = 0.45;

#[derive(Default)]
pub(crate) struct Cadence {
    frames: VecDeque<(f64, f64)>,
    period: Option<f64>,
    last_shown: f64,
}

impl Cadence {
    pub(crate) fn hold(&mut self, arrived_ms: f64) -> f64 {
        let number = match self.frames.back() {
            Some(&(number, last)) => {
                let step = arrived_ms - last;
                if step.abs() < SAME_MS {
                    // Even a duplicate must not release before the
                    // previous frame's held release.
                    return (self.last_shown - arrived_ms).max(0.0);
                }
                if !(SAME_MS..STALL_MS).contains(&step) {
                    self.frames.clear();
                    self.period = None;
                    self.last_shown = 0.0;
                    0.0
                } else {
                    let skipped = self.period.map_or(1.0, |period| (step / period).round());
                    number + skipped.max(1.0)
                }
            }
            None => 0.0,
        };
        self.frames.push_back((number, arrived_ms));
        if self.frames.len() > WINDOW {
            self.frames.pop_front();
        }
        if self.frames.len() < WARM {
            self.last_shown = self.last_shown.max(arrived_ms);
            return 0.0;
        }
        let Some((period, mut residuals, count)) = self.fit() else {
            self.last_shown = self.last_shown.max(arrived_ms);
            return 0.0;
        };
        self.period = Some(period);
        let own = residuals[count - 1];
        // Sort the stack array in place; no per-frame allocation.
        let sorted = &mut residuals[..count];
        sorted.sort_by(f64::total_cmp);
        let at = |share: f64| sorted[((sorted.len() - 1) as f64 * share).round() as usize];
        if at(ENVELOPE) - at(1.0 - ENVELOPE) > MAX_SPREAD_SHARE * period {
            self.last_shown = self.last_shown.max(arrived_ms);
            return 0.0;
        }
        let hold = (at(ENVELOPE) - own).clamp(0.0, MAX_HOLD_MS.min(MAX_HOLD_SHARE * period));
        // Releases never go backwards: a jittered arrival after a
        // held frame would otherwise show before it.
        let hold = hold.max(self.last_shown - arrived_ms).max(0.0);
        self.last_shown = arrived_ms + hold;
        hold
    }

    fn fit(&self) -> Option<(f64, [f64; WINDOW], usize)> {
        let (first_number, first_ms) = *self.frames.front()?;
        let count = self.frames.len() as f64;
        let (mut sum_x, mut sum_y) = (0.0, 0.0);
        for &(number, ms) in &self.frames {
            sum_x += number - first_number;
            sum_y += ms - first_ms;
        }
        let (mean_x, mean_y) = (sum_x / count, sum_y / count);
        let (mut xx, mut xy) = (0.0, 0.0);
        for &(number, ms) in &self.frames {
            let (x, y) = (number - first_number, ms - first_ms);
            xx += (x - mean_x) * (x - mean_x);
            xy += (x - mean_x) * (y - mean_y);
        }
        let period = xy / xx;
        if !(2.0..100.0).contains(&period) {
            return None;
        }
        let intercept = mean_y - period * mean_x;
        let mut residuals = [0.0; WINDOW];
        for (residual, &(number, ms)) in residuals.iter_mut().zip(&self.frames) {
            *residual = (ms - first_ms) - (intercept + period * (number - first_number));
        }
        Some((period, residuals, self.frames.len()))
    }
}

#[cfg(test)]
mod tests;
