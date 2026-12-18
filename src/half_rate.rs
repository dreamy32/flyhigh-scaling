const AVERAGE_MS: f64 = 300.0;
const STALL_MS: f64 = 250.0;
const MIN_REFRESH_HZ: f64 = 100.0;
const START: std::ops::RangeInclusive<f64> = 1.5..=2.6;
const STAY: std::ops::RangeInclusive<f64> = 1.35..=2.9;
const START_WORK: f64 = 0.85;
const STAY_WORK: f64 = 1.2;

#[derive(Default)]
pub(crate) struct HalfRate {
    last_ms: Option<f64>,
    interval_ms: Option<f64>,
    held: bool,
}

impl HalfRate {
    pub(crate) fn frame(&mut self, now_ms: f64, refresh_hz: f64, work_ms: f64) -> bool {
        let gap = self.last_ms.replace(now_ms).map(|last| now_ms - last);
        if let Some(gap) = gap.filter(|gap| (0.0..STALL_MS).contains(gap)) {
            let average = self.interval_ms.unwrap_or(gap);
            let weight = 1.0 - (-gap / AVERAGE_MS).exp();
            self.interval_ms = Some(average + (gap - average) * weight);
        }
        let Some(interval) = self.interval_ms else {
            return self.held;
        };
        let refreshes = interval * refresh_hz / 1000.0;
        let (range, work) = if self.held {
            (STAY, STAY_WORK)
        } else {
            (START, START_WORK)
        };
        self.held = refresh_hz >= MIN_REFRESH_HZ
            && range.contains(&refreshes)
            && work_ms <= work * interval;
        self.held
    }

    pub(crate) fn interval_ms(&self) -> Option<f64> {
        self.interval_ms
    }
}

#[cfg(test)]
mod tests;
