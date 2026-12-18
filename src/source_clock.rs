use crate::zones::{COLS, GridRect, ROWS, Report};

pub(crate) type Changed = [u32; ROWS];

const QUIET_MS: f64 = 250.0;
const LARGER: f64 = 1.5;
const GONE_AFTER: u32 = 3;
const CELLS_PER_CHANGE: u32 = 128;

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
        let Some(largest) = zones.clone().next() else {
            return;
        };
        let Some(followed) = self.zone else {
            self.zone = Some(largest);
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
        if cells > 0 && cells >= zone.area() as u32 / CELLS_PER_CHANGE {
            self.last_ms = Some(now_ms);
            return true;
        }
        self.last_ms.is_none_or(|last| now_ms - last >= QUIET_MS)
    }
}

#[cfg(test)]
mod tests;
