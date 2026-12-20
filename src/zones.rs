use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

pub(crate) const COLS: usize = 32;
pub(crate) const ROWS: usize = 18;
pub(crate) const SAMPLE_SIZE: (u32, u32) = (COLS as u32 * 4, ROWS as u32 * 4);
type Events = [u128; 4];
const CELLS: usize = COLS * ROWS;
const SECOND: i64 = 10_000_000;
type Samples = [[u8; 3]; 16];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GridRect {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl GridRect {
    pub(crate) fn area(self) -> usize {
        self.right.saturating_sub(self.left) * self.bottom.saturating_sub(self.top)
    }

    pub(crate) fn overlap(self, b: Self) -> f64 {
        let common = Self {
            left: self.left.max(b.left),
            top: self.top.max(b.top),
            right: self.right.min(b.right),
            bottom: self.bottom.min(b.bottom),
        }
        .area();
        common as f64 / (self.area() + b.area() - common) as f64
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Zone {
    pub rect: GridRect,
    pub changes_hz: f64,
    cells: usize,
    hits: u8,
}

#[derive(Clone)]
pub(crate) struct Report {
    pub gpu: bool,
    pub sampled_hz: f64,
    pub zones: Vec<Zone>,
    pub captured: Instant,
}

struct Sample {
    gpu: bool,
    pts: i64,
    captured: Instant,
    size: (u32, u32),
    pixels: Arc<[u8]>,
}

pub(crate) struct Observer {
    tx: SyncSender<Sample>,
    cpu_in_flight: Arc<AtomicBool>,
    pub enabled: Arc<AtomicBool>,
    pub missed: AtomicU64,
    pub missing_pts: AtomicU64,
    pub gpu_drops: AtomicU64,
    pub behind: Arc<AtomicU64>,
    report: Arc<Mutex<Option<Arc<Report>>>>,
}

#[derive(Debug, PartialEq)]
enum Follows {
    Next,
    Behind,
    Break(&'static str),
}

impl Observer {
    pub fn new(enabled: Arc<AtomicBool>) -> std::io::Result<Self> {
        let (tx, rx) = sync_channel::<Sample>(3);
        let cpu_in_flight = Arc::new(AtomicBool::new(false));
        let worker_cpu = cpu_in_flight.clone();
        let report = Arc::new(Mutex::new(None));
        let published = report.clone();
        let behind = Arc::new(AtomicU64::new(0));
        let skipped = behind.clone();
        thread::Builder::new()
            .name("zone-observer".into())
            .spawn(move || {
                crate::capture::zone_gpu::prepare_shader();
                let mut detector = Detector::default();
                while let Ok(frame) = rx.recv() {
                    match detector.follows(&frame) {
                        Follows::Next => {
                            if let Some(result) = detector.observe(&frame) {
                                *published.lock().unwrap() = Some(Arc::new(result));
                            }
                        }
                        Follows::Behind => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                        }
                        Follows::Break(reason) => {
                            if reason != "gap" {
                                crate::diagnostics::event(
                                    "info",
                                    "zones.reset",
                                    None,
                                    format!(
                                        "{reason}, {:+.1} ms",
                                        (frame.pts - detector.last) as f64 / 1e4
                                    ),
                                );
                            }
                            detector = Detector::default();
                            *published.lock().unwrap() = None;
                            if let Some(result) = detector.observe(&frame) {
                                *published.lock().unwrap() = Some(Arc::new(result));
                            }
                        }
                    }
                    if !frame.gpu {
                        worker_cpu.store(false, Ordering::Release);
                    }
                }
            })?;
        Ok(Self {
            tx,
            cpu_in_flight,
            enabled,
            missed: AtomicU64::new(0),
            missing_pts: AtomicU64::new(0),
            gpu_drops: AtomicU64::new(0),
            behind,
            report,
        })
    }

    pub fn offer(
        &self,
        pts: Option<i64>,
        size: (u32, u32),
        gpu: bool,
        captured: Instant,
        pixels: Arc<[u8]>,
    ) {
        let Some(pts) = pts else {
            self.missing_pts.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if !gpu && self.cpu_in_flight.swap(true, Ordering::AcqRel) {
            self.missed.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if self
            .tx
            .try_send(Sample {
                pts,
                size,
                captured,
                pixels,
                gpu,
            })
            .is_err()
        {
            if !gpu {
                self.cpu_in_flight.store(false, Ordering::Release);
            }
            self.missed.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn report(&self) -> Option<Arc<Report>> {
        // Called on every capture frame: hand out the shared report instead
        // of cloning its zone Vec; a new Arc is made only when the detector
        // publishes a new report.
        self.report
            .lock()
            .unwrap()
            .as_ref()
            .filter(|r| r.captured.elapsed().as_millis() < 2000)
            .cloned()
    }
}

#[derive(Default)]
struct Detector {
    gpu: bool,
    size: (u32, u32),
    offsets: Vec<[usize; 16]>,
    anchors: Vec<Samples>,
    changes: Vec<Events>,
    start: i64,
    last: i64,
    times: Vec<i64>,
    previous: Vec<Zone>,
}

impl Detector {
    fn follows(&self, frame: &Sample) -> Follows {
        if self.offsets.is_empty() {
            Follows::Next
        } else if frame.size != self.size {
            Follows::Break("size")
        } else if frame.gpu != self.gpu {
            Follows::Break("sampling path")
        } else if frame.pts > self.last.saturating_add(SECOND) {
            Follows::Break("gap")
        } else if frame.pts < self.last.saturating_sub(SECOND) {
            Follows::Break("time went back")
        } else if frame.pts <= self.last {
            Follows::Behind
        } else {
            Follows::Next
        }
    }

    fn observe(&mut self, frame: &Sample) -> Option<Report> {
        let extent = if frame.gpu { SAMPLE_SIZE } else { frame.size };
        let (w, h) = (extent.0 as usize, extent.1 as usize);
        if w < COLS || h < ROWS || w.checked_mul(h)?.checked_mul(4)? != frame.pixels.len() {
            return None;
        }
        let first = self.offsets.is_empty();
        if first {
            self.gpu = frame.gpu;
            self.size = frame.size;
            self.start = frame.pts;
            self.anchors.resize(CELLS, [[0; 3]; 16]);
            self.changes.resize(CELLS, [0; 4]);
            self.offsets = (0..CELLS)
                .map(|cell| {
                    std::array::from_fn(|n| {
                        let x = ((cell % COLS) * 8 + 2 * (n % 4) + 1) * w / (8 * COLS);
                        let y = ((cell / COLS) * 8 + 2 * (n / 4) + 1) * h / (8 * ROWS);
                        4 * (y * w + x)
                    })
                })
                .collect();
        }
        if !first && frame.pts - self.last < SECOND / 500 {
            return None;
        }
        self.last = frame.pts;
        let word = self.times.len() / 128;
        let bit = 1u128 << (self.times.len() % 128);
        for (cell, offsets) in self.offsets.iter().enumerate() {
            let samples: Samples =
                offsets.map(|at| [frame.pixels[at], frame.pixels[at + 1], frame.pixels[at + 2]]);
            let anchor = &mut self.anchors[cell];
            let support = samples
                .iter()
                .zip(anchor.iter())
                .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) >= 2))
                .count();
            if first || support >= 4 {
                if !first {
                    self.changes[cell][word] |= bit;
                }
                *anchor = samples;
            }
        }
        self.times.push(frame.pts);
        if frame.pts - self.start < SECOND {
            return None;
        }
        let mut groups = components(&self.changes, &self.times);
        for zone in &mut groups {
            let best = self
                .previous
                .iter()
                .enumerate()
                .map(|(i, p)| (i, zone.rect.overlap(p.rect)))
                .filter(|(_, score)| *score >= 0.5)
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((i, _)) = best {
                zone.hits = self.previous.swap_remove(i).hits.saturating_add(1);
            }
        }
        self.previous = groups;
        let n = self.times.len() - usize::from(self.times[0] == self.start);
        let report = Report {
            gpu: self.gpu,
            sampled_hz: n as f64 * SECOND as f64 / (frame.pts - self.start) as f64,
            zones: self
                .previous
                .iter()
                .filter(|z| z.hits >= 2)
                .cloned()
                .collect(),
            captured: frame.captured,
        };
        self.start = frame.pts;
        self.times.clear();
        self.changes.fill([0; 4]);
        Some(report)
    }
}

fn components(events: &[Events], times: &[i64]) -> Vec<Zone> {
    let counts: Vec<u32> = events
        .iter()
        .map(|words| words.iter().map(|v| v.count_ones()).sum())
        .collect();
    let mut visited = [false; CELLS];
    let mut groups = Vec::new();
    for seed in 0..CELLS {
        if visited[seed] || counts[seed] < 4 {
            continue;
        }
        let mut cells = vec![seed];
        visited[seed] = true;
        let mut head = 0;
        let mut votes = [0u16; 512];
        let mut rect = GridRect {
            left: COLS,
            top: ROWS,
            right: 0,
            bottom: 0,
        };
        while head < cells.len() {
            let i = cells[head];
            head += 1;
            let (x, y) = (i % COLS, i / COLS);
            rect.left = rect.left.min(x);
            rect.top = rect.top.min(y);
            rect.right = rect.right.max(x + 1);
            rect.bottom = rect.bottom.max(y + 1);
            for (word, mut mask) in events[i].into_iter().enumerate() {
                while mask != 0 {
                    votes[word * 128 + mask.trailing_zeros() as usize] += 1;
                    mask &= mask - 1;
                }
            }
            for (nx, ny) in [
                (x.wrapping_sub(1), y),
                (x + 1, y),
                (x, y.wrapping_sub(1)),
                (x, y + 1),
            ] {
                if nx >= COLS || ny >= ROWS {
                    continue;
                }
                let j = ny * COLS + nx;
                let same: u32 = events[i]
                    .iter()
                    .zip(events[j])
                    .map(|(a, b)| (a & b).count_ones())
                    .sum();
                let either = counts[i] + counts[j] - same;
                if !visited[j] && counts[j] >= 4 && same * 3 >= either * 2 {
                    visited[j] = true;
                    cells.push(j);
                }
            }
        }
        if cells.len() < 4 || cells.len() * 2 < rect.area() {
            continue;
        }
        let mut accepted = times
            .iter()
            .zip(votes)
            .filter_map(|(&t, v)| (usize::from(v) * 2 >= cells.len()).then_some(t));
        let Some(first) = accepted.next() else {
            continue;
        };
        let mut last = first;
        let mut intervals = 0;
        for t in accepted {
            last = t;
            intervals += 1;
        }
        if intervals >= 3 && last > first {
            groups.push(Zone {
                rect,
                cells: cells.len(),
                hits: 1,
                changes_hz: f64::from(intervals) * SECOND as f64 / (last - first) as f64,
            });
        }
    }
    groups.sort_by_key(|zone| std::cmp::Reverse(zone.cells));
    groups
}

#[cfg(test)]
mod tests;
