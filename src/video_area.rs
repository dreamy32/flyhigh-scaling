//! Where the video is in a window that shows more than a video: a browser tab.
//!
//! Windows captures the window as one picture, so a hover effect, a chat, an animation or the player's own buttons
//! arrive as frames too. Taken as the video's, they break its rhythm, and everything on the page waits for the video's
//! lookahead. A video is what changes a large area at an even pace, slower than the display. This finds it from the
//! cells each capture changes, says which captures are its frames, and tells the output what to cover: the video
//! alone, or nothing while there is none.

use std::collections::VecDeque;

use crate::{
    source_clock::Changed,
    zones::{COLS, GridRect, ROWS},
};

const CELLS: usize = COLS * ROWS;
const WINDOW: GridRect = GridRect {
    left: 0,
    top: 0,
    right: COLS,
    bottom: ROWS,
};
const NOTHING: Changed = [0; ROWS];
/// The smallest video worth generating for, and the smallest change that is one where a video was before.
const SMALLEST: usize = CELLS / 12;
const SMALLEST_THERE: usize = 8;
/// From this share of the window on, the output covers all of it.
const WHOLE: f64 = 0.85;
/// A slower "video" is a page that changes now and then.
const SLOWEST_HZ: f64 = 9.0;
/// The display has to be this much faster than the video, or there is nothing to generate.
const ROOM: f64 = 1.9;
/// Closer to the display's rate than this it is no video: something moves on nearly every refresh.
const QUICK: f64 = 1.6;
/// What was captured this long is looked through for a video.
const RECENT_MS: f64 = 800.0;
/// Even changes that are a video. A page that scrolls changes as fast as one of 60 fps, so that takes more of them.
const BEATS: usize = 5;
const BEATS_FAST: usize = 18;
const PLAIN_HZ: f64 = 35.0;
/// Frames go to the stream from so many even changes on, to have it ready when they are a video.
const BEATS_LIKELY: usize = 3;
/// How many refreshes a frame may be from where an even pace has it.
const OFF_GRID: f64 = 1.1;
const OFF_GRID_FAST: f64 = 0.75;
/// This share of an earlier change is the same area again.
const SAME: f64 = 0.4;
/// A part this full is one area.
const FULL: f64 = 0.6;
/// This share of the video's frames has to come in a second, or it has stopped.
const ALIVE: f64 = 0.6;
const ALIVE_HZ: f64 = 24.0;
const SECOND: f64 = 1000.0;
const LEARN_MS: f64 = 500.0;
/// Another video takes over when it is this much larger.
const LARGER: f64 = 1.5;
/// How often only a part of the video moved before the rest counts as page: in a calm shot little moves.
const SHRINK_AFTER: u32 = 40;
/// A cell that changes with this share of the video's frames belongs to it.
const OFTEN: f64 = 0.5;
/// One outside its area has to change with this share of them: a glow around the video is drawn with every other one.
const MOSTLY: f64 = 0.7;
/// How early a frame of the video may come, of its interval.
const EARLY: f64 = 0.75;
/// A page scrolls on nearly every refresh, a part of the video that was missed moves with the video.
const FAST: f64 = 0.6;
/// Changes less than this many refreshes apart came on one refresh and the next. A video does not do that, also one
/// that goes from 30 new pictures a second to 60 and back, as streams and recorded games do.
const NEXT: f64 = 1.5;
/// So many changes of the page around the video, or so many of the last ones of the whole area, came faster than the
/// video's frames: the page scrolls.
const SCROLLS: usize = 3;
const RUSHED: usize = 3;
const RUSHED_OF: usize = 6;
const NEXT_OF: usize = 8;
const RESTLESS_MS: f64 = 3000.0;
const FASTEST_COMMON: f64 = 60.0;
const SCROLL_CELLS: u32 = 12;

/// What a capture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Capture {
    /// A frame of the video.
    Frame,
    /// Something else that moved.
    Page,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct View {
    /// Nothing to generate for: the window itself is shown.
    pub hidden: bool,
    /// The part of the window the output covers; all of it when None.
    pub area: Option<GridRect>,
}

struct Found {
    area: GridRect,
    hz: f64,
    beats: usize,
}

#[derive(Default)]
pub(crate) struct VideoArea {
    /// The window is fullscreen: it is the video, whatever part of it moves.
    fullscreen: bool,
    refresh_hz: f64,
    recent: VecDeque<(f64, Changed)>,
    /// Where the last video was: the next one mostly plays there too.
    place: Option<GridRect>,
    likely: bool,
    starts: bool,
    /// The last video was soon lost again: the next one takes more even changes.
    restless: bool,
    video: Option<Video>,
}

struct Video {
    area: GridRect,
    hz: f64,
    since: f64,
    /// When its frames came, and those that changed as much as usual.
    counted: VecDeque<f64>,
    broad: Option<f64>,
    /// How many cells a frame of it changes.
    usual: f64,
    /// Small changes before its next frame was due.
    early: u32,
    rushed: VecDeque<bool>,
    next: VecDeque<bool>,
    scrolls: VecDeque<f64>,
    /// With how many of the last frames each cell changed, and which changed between two of them: the page's.
    changes: Vec<u16>,
    frames: u16,
    between: Changed,
    /// Cells of the page that move all the time: another video, an advert.
    busy: Changed,
    moved: Vec<u16>,
    learned: f64,
    smaller: (u32, Option<GridRect>),
}

impl VideoArea {
    pub(crate) fn set_window(&mut self, fullscreen: bool, refresh_hz: u32) {
        self.refresh_hz = f64::from(refresh_hz);
        if self.fullscreen != fullscreen {
            // the page is laid out anew
            *self = Self {
                fullscreen,
                refresh_hz: self.refresh_hz,
                ..Self::default()
            };
        }
    }

    /// Whether the frame that just came is the first of a video, so nothing before it says how it is paced.
    pub(crate) fn started(&mut self) -> bool {
        std::mem::take(&mut self.starts)
    }

    /// Takes the cells that changed since the capture before.
    pub(crate) fn capture(&mut self, now: f64, changed: &Changed) -> Capture {
        self.recent.push_back((now, *changed));
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now - at > RECENT_MS)
        {
            self.recent.pop_front();
        }
        let whole = self.fullscreen;
        if let Some(video) = &mut self.video {
            let area = video.area;
            let quick = self.refresh_hz > 0.0 && video.hz * QUICK > self.refresh_hz;
            let refresh = 1000.0 / self.refresh_hz;
            let capture = video
                .capture(now, changed, whole, refresh)
                .filter(|_| !quick);
            let Some(capture) = capture else {
                // where 60 fps leaves no room, a video that goes there and back is one only for moments
                self.restless =
                    now - video.since < RESTLESS_MS && self.refresh_hz < ROOM * FASTEST_COMMON;
                self.stop();
                // what came before is no part of what follows
                self.recent.clear();
                return Capture::Page;
            };
            if capture == Capture::Frame || whole {
                return capture;
            }
            let larger = |rect: GridRect| {
                rect.area() as f64 >= LARGER * area.area() as f64 && !inside(area, rect)
            };
            if !largest(changed).is_some_and(|(rect, _)| larger(rect)) {
                return capture;
            }
            match self.find(changed) {
                Some(found) if larger(found.area) && found.enough(self.restless) => {
                    self.video = None;
                    self.place = None;
                    self.likely = false;
                }
                _ => return capture,
            }
        }
        let found = self.find(changed);
        let likely = found.is_some();
        if likely && !self.likely {
            self.starts = true;
        }
        self.likely = likely;
        let Some(found) = found else {
            return Capture::Page;
        };
        if found.enough(self.restless) {
            let place = self
                .place
                .filter(|place| place.overlap(found.area) >= 0.5 || inside(found.area, *place));
            let area = place.map_or(found.area, |place| around(place, found.area));
            let from = now - (found.beats - 1) as f64 * 1000.0 / found.hz;
            self.video = Some(Video::new(
                now,
                area,
                found.hz,
                self.busy(from, found.beats),
            ));
            self.likely = false;
        }
        Capture::Frame
    }

    /// The cells that moved about as often as the video since it is seen: another video, an advert.
    fn busy(&self, from: f64, beats: usize) -> Changed {
        let since: Vec<_> = (self.recent.iter())
            .filter(|(at, _)| *at >= from - 1.0)
            .collect();
        let mut cells = NOTHING;
        for cell in 0..CELLS {
            let (row, bit) = (cell / COLS, 1 << (cell % COLS));
            let times = since.iter().filter(|(_, changed)| changed[row] & bit != 0);
            if times.count() * 2 >= beats {
                cells[row] |= bit;
            }
        }
        cells
    }

    fn stop(&mut self) {
        self.place = self.video.take().map(|video| video.area).or(self.place);
        self.likely = false;
    }

    /// The area the last capture changed, if it has changed at an even pace.
    fn find(&self, changed: &Changed) -> Option<Found> {
        let place = if self.fullscreen {
            Some(WINDOW)
        } else {
            self.place
        };
        let there = place
            .map(|place| (place, within(changed, place)))
            .filter(|(_, cells)| count(cells) as usize >= SMALLEST_THERE);
        let (cells, area) = match largest(changed) {
            Some((rect, cells)) if there.is_none_or(|(place, _)| !inside(rect, place)) => {
                let size = count(&cells) as usize;
                if size < SMALLEST || (size as f64) < FULL * rect.area() as f64 {
                    return None;
                }
                (cells, rect)
            }
            _ => there.map(|(place, cells)| (cells, place))?,
        };
        let least = f64::from(count(&cells)) * SAME;
        let mut beats = Vec::new();
        let mut areas = Vec::new();
        for (at, before) in self.recent.iter().rev() {
            let same = both(before, &cells);
            if f64::from(count(&same)) < least {
                continue;
            }
            beats.push(*at);
            areas.push(
                largest(before)
                    .filter(|(rect, _)| rect.overlap(area) >= 0.5)
                    .filter(|(rect, cells)| fills(cells, *rect))
                    .map_or(area, |(rect, _)| rect),
            );
        }
        // the frames of a video keep to a grid, give or take a refresh; a page that scrolls drifts off it
        let refresh = 1000.0
            / if self.refresh_hz > 0.0 {
                self.refresh_hz
            } else {
                60.0
            };
        let mut count = beats.len().min(BEATS_FAST);
        while count >= BEATS_LIKELY {
            let (interval, off) = grid(&beats[..count]);
            let hz = 1000.0 / interval;
            let most = if hz > PLAIN_HZ {
                OFF_GRID_FAST
            } else {
                OFF_GRID
            };
            let even = off <= most * refresh;
            if even && hz >= SLOWEST_HZ && (self.refresh_hz == 0.0 || hz * ROOM <= self.refresh_hz)
            {
                return Some(Found {
                    // not what came before them: a page that scrolled the video here
                    area: if self.fullscreen {
                        WINDOW
                    } else {
                        areas[..count].iter().copied().fold(area, around)
                    },
                    hz,
                    beats: count,
                });
            }
            count -= 1;
        }
        None
    }

    pub(crate) fn view(&mut self, now: f64) -> View {
        if self.video.as_ref().is_some_and(|video| video.stopped(now)) {
            self.stop();
        }
        match &self.video {
            None => View {
                hidden: true,
                area: None,
            },
            Some(video) => View {
                hidden: false,
                area: covered(video.area),
            },
        }
    }
}

impl Found {
    fn enough(&self, restless: bool) -> bool {
        self.beats
            >= if restless || self.hz > PLAIN_HZ {
                BEATS_FAST
            } else {
                BEATS
            }
    }
}

impl Video {
    fn new(now: f64, area: GridRect, hz: f64, busy: Changed) -> Self {
        Self {
            area,
            hz,
            since: now,
            counted: VecDeque::from([now]),
            broad: Some(now),
            usual: 0.0,
            early: 0,
            rushed: VecDeque::new(),
            next: VecDeque::new(),
            scrolls: VecDeque::new(),
            changes: vec![0; CELLS],
            frames: 0,
            between: NOTHING,
            busy,
            moved: vec![0; CELLS],
            learned: now,
            smaller: (0, None),
        }
    }

    fn stopped(&self, now: f64) -> bool {
        let recent = self.counted.iter().filter(|&&at| now - at < SECOND);
        let seen = (now - self.since).min(SECOND);
        // a second is long to wait for one that stands still at once
        let silent = self
            .counted
            .back()
            .is_none_or(|&at| now - at > SECOND / 2.0);
        silent || seen >= SECOND && (recent.count() as f64) < ALIVE * self.hz.min(ALIVE_HZ)
    }

    /// None when the page scrolls.
    fn capture(
        &mut self,
        now: f64,
        changed: &Changed,
        fullscreen: bool,
        refresh: f64,
    ) -> Option<Capture> {
        // a video as large as the window has no page to scroll, only bars its buttons lie on
        if !fullscreen && covered(self.area).is_some() && self.scrolls(now, changed, refresh) {
            return None;
        }
        if !fullscreen && surrounds(changed, self.area) {
            return Some(Capture::Page);
        }
        let period = 1000.0 / self.hz;
        let since = self.counted.back().map_or(f64::INFINITY, |last| now - last);
        let cells = f64::from(count(&within(changed, self.area)));
        // a part of the picture that moves faster than the video is the player's, even where a calm shot moves less
        let most = cells * 3.0 >= self.area.area() as f64;
        let soon = since < EARLY * period;
        let broad = cells > 0.0 && cells * 2.0 >= self.usual && (most || !soon);
        if broad {
            if self.rushed.len() == RUSHED_OF {
                self.rushed.pop_front();
            }
            if self.next.len() == NEXT_OF {
                self.next.pop_front();
            }
            self.rushed.push_back(most && since < FAST * period);
            self.next.push_back(most && since < NEXT * refresh);
            if self.rushed.iter().filter(|&&rushed| rushed).count() >= RUSHED
                && self.next.iter().filter(|&&next| next).count()
                    >= if now - self.since < SECOND { 1 } else { 2 }
            {
                return None;
            }
            let share = if self.usual == 0.0 { 1.0 } else { 0.1 };
            self.usual += (cells - self.usual) * share;
            self.broad = Some(now);
        } else {
            // the player's buttons, a tooltip: they come with the video's next frame, unless they come in its rhythm
            // alone. Then it is the video, in a calm shot.
            let quiet = self.broad.is_none_or(|at| now - at > 3.2 * period);
            if cells == 0.0 || soon || self.early > 0 && !quiet {
                self.early += u32::from(cells > 0.0 && soon);
                for (between, changed) in self.between.iter_mut().zip(changed) {
                    *between |= changed;
                }
                return Some(Capture::Page);
            }
            self.usual += (cells - self.usual) * 0.1;
        }
        self.early = 0;
        self.counted.push_back(now);
        while self.counted.front().is_some_and(|&at| now - at > SECOND) {
            self.counted.pop_front();
        }
        self.learn(now, changed, fullscreen);
        Some(Capture::Frame)
    }

    fn scrolls(&mut self, now: f64, changed: &Changed, refresh: f64) -> bool {
        let video = mask(self.area);
        let (mut cells, mut moved) = (0, 0);
        for ((changed, video), busy) in changed.iter().zip(video).zip(self.busy) {
            let page = columns(self.area) & !video & !busy;
            cells += page.count_ones();
            moved += (changed & page).count_ones();
        }
        if moved < SCROLL_CELLS || moved * 3 < cells {
            return false;
        }
        let fast = FAST * 1000.0 / self.hz;
        if self.scrolls.back().is_some_and(|&last| now - last > fast) {
            self.scrolls.clear();
        }
        self.scrolls.push_back(now);
        self.scrolls.len() >= SCROLLS
            && (self.scrolls.iter().zip(self.scrolls.iter().skip(1)))
                .any(|(before, after)| after - before < NEXT * refresh)
    }

    /// The area from the cells that change with the video's frames, and its rate from when they came.
    fn learn(&mut self, now: f64, changed: &Changed, fullscreen: bool) {
        let between = std::mem::take(&mut self.between);
        self.frames += 1;
        for cell in 0..CELLS {
            let (row, bit) = (cell / COLS, 1 << (cell % COLS));
            self.changes[cell] += u16::from(changed[row] & !between[row] & bit != 0);
            self.moved[cell] += u16::from((changed[row] | between[row]) & bit != 0);
        }
        if now - self.learned < LEARN_MS || self.frames < 8 {
            return;
        }
        self.learned = now;
        let gaps: Vec<f64> = (self.counted.iter().zip(self.counted.iter().skip(1)))
            .map(|(before, after)| after - before)
            .collect();
        if gaps.len() >= 8 {
            self.hz = (1000.0 / median(&gaps)).max(SLOWEST_HZ);
        }
        let frames = f64::from(self.frames);
        let cells_of = |counts: &[u16], share: f64| {
            let often = frames * share;
            let mut cells = NOTHING;
            for (cell, &count) in counts.iter().enumerate() {
                if f64::from(count) >= often {
                    cells[cell / COLS] |= 1 << (cell % COLS);
                }
            }
            cells
        };
        let moving = cells_of(&self.changes, OFTEN);
        let steady = cells_of(&self.changes, MOSTLY);
        self.busy = cells_of(&self.moved, OFTEN);
        self.changes.fill(0);
        self.moved.fill(0);
        self.frames = 0;
        if fullscreen {
            return;
        }
        let grown = largest_from(&steady, &mask(self.area));
        if let Some((rect, cells)) = grown.filter(|(rect, _)| !inside(*rect, self.area)) {
            if fills(&cells, rect) {
                self.area = around(self.area, rect);
                self.smaller = (0, None);
            }
            return;
        }
        let Some((rect, _)) = largest(&within(&moving, self.area)) else {
            return;
        };
        if (rect.area() as f64) < 0.8 * self.area.area() as f64 {
            let (count, so_far) = self.smaller;
            let all = so_far.map_or(rect, |so_far| around(so_far, rect));
            self.smaller = (count + 1, Some(all));
            if count + 1 >= SHRINK_AFTER && all.area() >= SMALLEST {
                self.area = all;
                self.smaller = (0, None);
            }
        } else {
            self.smaller = (0, None);
        }
    }
}

/// What the output covers for a video there; None is the whole window. A cell more on each side: an edge that was missed
/// would show a strip of the video ahead of the rest.
fn covered(area: GridRect) -> Option<GridRect> {
    let padded = GridRect {
        left: area.left.saturating_sub(1),
        top: area.top.saturating_sub(1),
        right: (area.right + 1).min(COLS),
        bottom: (area.bottom + 1).min(ROWS),
    };
    ((padded.area() as f64) < WHOLE * CELLS as f64).then_some(padded)
}

/// The interval at which times, the newest first, are the most even, and how far off it they are.
fn grid(times: &[f64]) -> (f64, f64) {
    let middle = (times.len() - 1) as f64 / 2.0;
    let place = |n: usize| middle - n as f64;
    let (mut sum, mut squares) = (0.0, 0.0);
    for (n, time) in times.iter().enumerate() {
        sum += place(n) * (time - times[0]);
        squares += place(n) * place(n);
    }
    let interval = sum / squares;
    let (mut least, mut most) = (f64::INFINITY, f64::NEG_INFINITY);
    for (n, time) in times.iter().enumerate() {
        let off = time - times[0] - place(n) * interval;
        (least, most) = (least.min(off), most.max(off));
    }
    (interval, (most - least) / 2.0)
}

fn median(gaps: &[f64]) -> f64 {
    let mut gaps = gaps.to_vec();
    gaps.sort_by(f64::total_cmp);
    gaps[gaps.len() / 2]
}

fn largest(cells: &Changed) -> Option<(GridRect, Changed)> {
    largest_from(cells, &[u32::MAX; ROWS])
}

/// The most cells that touch each other, from those in `from`, and the area around them.
fn largest_from(cells: &Changed, from: &Changed) -> Option<(GridRect, Changed)> {
    let mut left = *cells;
    let mut largest: Option<(u32, Changed)> = None;
    for row in 0..ROWS {
        while left[row] & from[row] != 0 {
            let mut part = NOTHING;
            let start = left[row] & from[row];
            part[row] = start & start.wrapping_neg();
            loop {
                let mut grown = part;
                for y in 0..ROWS {
                    let mut next = part[y] | part[y] << 1 | part[y] >> 1;
                    if y > 0 {
                        next |= part[y - 1];
                    }
                    if y + 1 < ROWS {
                        next |= part[y + 1];
                    }
                    grown[y] = next & left[y];
                }
                if grown == part {
                    break;
                }
                part = grown;
            }
            for (left, part) in left.iter_mut().zip(part) {
                *left &= !part;
            }
            let size = count(&part);
            if largest.is_none_or(|(most, _)| size > most) {
                largest = Some((size, part));
            }
        }
    }
    let (_, part) = largest?;
    let columns = part.iter().fold(0, |all, row| all | row);
    Some((
        GridRect {
            left: columns.trailing_zeros() as usize,
            top: part.iter().position(|&row| row != 0)?,
            right: COLS - columns.leading_zeros() as usize,
            bottom: part.iter().rposition(|&row| row != 0)? + 1,
        },
        part,
    ))
}

fn columns(rect: GridRect) -> u32 {
    (((1_u64 << rect.right.min(COLS)) - 1) & !((1_u64 << rect.left.min(COLS)) - 1)) as u32
}

fn mask(rect: GridRect) -> Changed {
    std::array::from_fn(|row| {
        if (rect.top..rect.bottom).contains(&row) {
            columns(rect)
        } else {
            0
        }
    })
}

fn both(a: &Changed, b: &Changed) -> Changed {
    std::array::from_fn(|row| a[row] & b[row])
}

fn within(changed: &Changed, rect: GridRect) -> Changed {
    both(changed, &mask(rect))
}

fn count(cells: &Changed) -> u32 {
    cells.iter().map(|row| row.count_ones()).sum()
}

fn fills(cells: &Changed, rect: GridRect) -> bool {
    f64::from(count(cells)) >= FULL * rect.area() as f64
}

/// Whether something around the video changed and nothing in it: a player's glow, the shadow of its frame. The cells at
/// the edge of the video show both.
fn surrounds(changed: &Changed, video: GridRect) -> bool {
    let inner = GridRect {
        left: video.left + 1,
        top: video.top + 1,
        right: video.right - 1,
        bottom: video.bottom - 1,
    };
    let all = count(changed);
    let outside = all - count(&within(changed, video));
    outside * 3 >= all && (count(&within(changed, inner)) as usize) < SMALLEST_THERE
}

fn inside(a: GridRect, b: GridRect) -> bool {
    a.left >= b.left && a.top >= b.top && a.right <= b.right && a.bottom <= b.bottom
}

fn around(a: GridRect, b: GridRect) -> GridRect {
    GridRect {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// The pixels of `area` in a picture of `size`, whole cells rounded outwards.
pub(crate) fn pixels(area: GridRect, size: (u32, u32)) -> (u32, u32, u32, u32) {
    let at = |cell: usize, cells: usize, size: u32, up: bool| {
        let scaled = cell as u64 * u64::from(size);
        (if up {
            scaled.div_ceil(cells as u64)
        } else {
            scaled / cells as u64
        }) as u32
    };
    (
        at(area.left, COLS, size.0, false),
        at(area.top, ROWS, size.1, false),
        at(area.right, COLS, size.0, true),
        at(area.bottom, ROWS, size.1, true),
    )
}

#[cfg(test)]
mod tests;
