use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const GAPS: usize = 8;
const REST: f64 = 0.75;
const EARLY: Duration = Duration::from_millis(6);

#[derive(Default)]
pub(crate) struct Rhythm {
    gaps: VecDeque<Duration>,
    last: Option<Instant>,
    rested: bool,
}

impl Rhythm {
    pub(crate) fn rests(&mut self, now: Instant) -> bool {
        let (Some(last), GAPS) = (self.last, self.gaps.len()) else {
            return false;
        };
        let shortest = self.gaps.iter().min().copied().unwrap_or_default();
        let rests = now.saturating_duration_since(last)
            < shortest.mul_f64(REST).min(shortest.saturating_sub(EARLY));
        self.rested |= rests;
        rests
    }

    pub(crate) fn repeat(&mut self) {
        self.rested = false;
    }

    pub(crate) fn new_frame(&mut self, now: Instant) {
        if std::mem::take(&mut self.rested) {
            self.gaps.clear();
        } else if let Some(last) = self.last {
            if self.gaps.len() == GAPS {
                self.gaps.pop_front();
            }
            self.gaps.push_back(now.saturating_duration_since(last));
        }
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests;
