use crate::zones::{COLS, GridRect, ROWS, Report};

pub(crate) type Changed = [u32; ROWS];

const QUIET_MS: f64 = 100.0;
const SMALLEST_ZONE: usize = COLS * ROWS / 8;
const LARGER: f64 = 1.5;
const GONE_AFTER: u32 = 3;
const CELLS_PER_CHANGE: u32 = 128;
const OUTSIDE_SHARE: u32 = 8;
const OUTSIDE_CELLS: u32 = 8;

#[derive(Default)]
pub(crate) struct SourceClock {
    zone: Option<GridRect>,
    missing: u32,
    reported: Option<std::time::Instant>,
    last_ms: Option<f64>,
}

impl SourceClock {
    pub(crate) fn report(&mut self, report: &Report) {
        if self.reported.replace(report.captured) != Some(report.captured) {
            self.zones(report.zones.iter().map(|zone| zone.rect));
        }
    }

    fn zones(&mut self, zones: impl Iterator<Item = GridRect> + Clone) {
        let zones = zones.filter(|zone| zone.area() >= SMALLEST_ZONE);
        let Some(largest) = zones.clone().next() else {
            self.missing += 1;
            if self.missing >= GONE_AFTER {
                self.zone = None;
                self.missing = 0;
            }
            return;
        };
        let Some(followed) = self.zone else {
            self.zone = Some(largest);
            self.missing = 0;
            return;
        };
        let same = zones
            .max_by(|a, b| a.overlap(followed).total_cmp(&b.overlap(followed)))
            .filter(|zone| zone.overlap(followed) >= 0.5);
        let grown = |from: GridRect| largest.area() as f64 >= LARGER * from.area() as f64;
        match same {
            Some(same) if !grown(same) => {
                self.zone = Some(same);
                self.missing = 0;
            }
            None if !grown(followed) && self.missing + 1 < GONE_AFTER => self.missing += 1,
            _ => {
                self.zone = Some(largest);
                self.missing = 0;
            }
        }
    }

    pub(crate) fn frame(&mut self, now_ms: f64, changed: &Changed) -> bool {
        let Some(zone) = self.zone else {
            return true;
        };
        let columns = (((1_u64 << zone.right.min(COLS)) - 1) & !((1_u64 << zone.left) - 1)) as u32;
        let cells: u32 = changed[zone.top.min(ROWS)..zone.bottom.min(ROWS)]
            .iter()
            .map(|row| (row & columns).count_ones())
            .sum();
        let outside = changed.iter().map(|row| row.count_ones()).sum::<u32>() - cells;
        let area = zone.area() as u32;
        if outside >= (area / OUTSIDE_SHARE).max(OUTSIDE_CELLS) {
            return true;
        }
        if cells > 0 && cells >= area / CELLS_PER_CHANGE {
            self.last_ms = Some(now_ms);
            return true;
        }
        self.last_ms.is_none_or(|last| now_ms - last >= QUIET_MS)
    }
}

#[cfg(test)]
mod tests;
