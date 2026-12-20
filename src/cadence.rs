use std::collections::VecDeque;

const WINDOW: usize = 120;
const WARM: usize = 24;
const SAME_MS: f64 = 0.5;
const STALL_MS: f64 = 250.0;
const ENVELOPE: f64 = 0.9;
const MAX_HOLD_MS: f64 = 3.0;
const MAX_HOLD_SHARE: f64 = 0.35;
const MAX_SPREAD_SHARE: f64 = 0.45;

#[derive(Default)]
pub(crate) struct Cadence {
    frames: VecDeque<(f64, f64)>,
    period: Option<f64>,
}

impl Cadence {
    pub(crate) fn hold(&mut self, arrived_ms: f64) -> f64 {
        let number = match self.frames.back() {
            Some(&(number, last)) => {
                let step = arrived_ms - last;
                if step.abs() < SAME_MS {
                    return 0.0;
                }
                if !(SAME_MS..STALL_MS).contains(&step) {
                    self.frames.clear();
                    self.period = None;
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
            return 0.0;
        }
        let Some((period, residuals)) = self.fit() else {
            return 0.0;
        };
        self.period = Some(period);
        let mut sorted = residuals.clone();
        sorted.sort_by(f64::total_cmp);
        let at = |share: f64| sorted[((sorted.len() - 1) as f64 * share).round() as usize];
        if at(ENVELOPE) - at(1.0 - ENVELOPE) > MAX_SPREAD_SHARE * period {
            return 0.0;
        }
        let own = residuals[residuals.len() - 1];
        (at(ENVELOPE) - own).clamp(0.0, MAX_HOLD_MS.min(MAX_HOLD_SHARE * period))
    }

    fn fit(&self) -> Option<(f64, Vec<f64>)> {
        let (first_number, first_ms) = *self.frames.front()?;
        let points: Vec<(f64, f64)> = self
            .frames
            .iter()
            .map(|&(number, ms)| (number - first_number, ms - first_ms))
            .collect();
        let count = points.len() as f64;
        let mean_x = points.iter().map(|p| p.0).sum::<f64>() / count;
        let mean_y = points.iter().map(|p| p.1).sum::<f64>() / count;
        let (mut xx, mut xy) = (0.0, 0.0);
        for &(x, y) in &points {
            xx += (x - mean_x) * (x - mean_x);
            xy += (x - mean_x) * (y - mean_y);
        }
        let period = xy / xx;
        if !(2.0..100.0).contains(&period) {
            return None;
        }
        let intercept = mean_y - period * mean_x;
        let residuals = points
            .iter()
            .map(|&(x, y)| y - (intercept + period * x))
            .collect();
        Some((period, residuals))
    }
}

#[cfg(test)]
mod tests;
