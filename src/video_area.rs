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

mod painted;

pub(crate) use painted::Part;
use painted::{Painted, Shown};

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
/// How often only a part of the video moved before the rest counts as page: in a calm shot little moves. After the page
/// was laid out anew twice is enough.
const SHRINK_AFTER: usize = 40;
const SHRINK_AFTER_PAGE: usize = 2;
const PAGE_ANEW_MS: f64 = 5000.0;
/// This share of what is around the video changed at once: another page, or it scrolled.
const ANEW: f64 = 0.6;
/// The cells most of its frames change fill this much of a video's rectangle. A glow and a calm shot do not.
const SOLID: f64 = 0.7;
/// A video found again this large where the last one was is the same one.
const STILL_THERE: f64 = 0.6;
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
/// The player's buttons fade in and out over the video this long at most, at every refresh or every other.
const FADE_MS: f64 = 500.0;
const FADE_NEXT: f64 = 2.5;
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
    pub area: Option<Part>,
}

struct Found {
    area: GridRect,
    /// Its frames filled the area, so its edges are known.
    sure: bool,
    /// Its rectangle, where Windows tells what is painted.
    part: Option<Part>,
    hz: f64,
    beats: usize,
}

#[derive(Default)]
pub(crate) struct VideoArea {
    /// The window is fullscreen: it is the video, whatever part of it moves.
    fullscreen: bool,
    refresh_hz: f64,
    recent: VecDeque<(f64, Changed)>,
    /// What Windows said was painted with these.
    painted: VecDeque<(f64, Vec<Part>)>,
    paints: Vec<Part>,
    /// Where the last video was: the next one mostly plays there too.
    place: Option<GridRect>,
    part: Option<Part>,
    /// When the page was last laid out anew, and whether the window was since the last capture.
    anew: f64,
    resized: bool,
    likely: bool,
    starts: bool,
    /// The last video was soon lost again: the next one takes more even changes.
    restless: bool,
    video: Option<Video>,
}

struct Video {
    area: GridRect,
    sure: bool,
    painted: Painted,
    hz: f64,
    since: f64,
    /// When its frames came, and those that changed as much as usual.
    counted: VecDeque<f64>,
    broad: Option<f64>,
    /// When Windows painted it, and it moved.
    shown: VecDeque<f64>,
    /// How many cells a frame of it changes.
    usual: f64,
    /// Small changes before its next frame was due.
    early: u32,
    rushed: VecDeque<bool>,
    /// The last change at this pace and the first one, with nothing around the video changed.
    fade: Option<(f64, f64)>,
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
    /// The rectangles that moved lately, and whether they were solid.
    seen: VecDeque<(GridRect, bool)>,
    /// When a larger or another rectangle was taken in: what is left of the one before has to go soon.
    grown: Option<f64>,
}

impl VideoArea {
    pub(crate) fn set_window(&mut self, fullscreen: bool, refresh_hz: u32) {
        self.refresh_hz = f64::from(refresh_hz);
        if self.fullscreen != fullscreen {
            // the page is laid out anew
            *self = Self {
                fullscreen,
                refresh_hz: self.refresh_hz,
                resized: true,
                ..Self::default()
            };
        }
    }

    /// Whether the frame that just came is the first of a video, so nothing before it says how it is paced.
    pub(crate) fn started(&mut self) -> bool {
        std::mem::take(&mut self.starts)
    }

    /// Takes the rectangles Windows says were painted for the capture that comes next.
    pub(crate) fn paints(&mut self, parts: Vec<Part>) {
        self.paints = parts;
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
        let paints = std::mem::take(&mut self.paints);
        self.painted.push_back((now, paints.clone()));
        while (self.painted.front()).is_some_and(|(at, _)| now - at > RECENT_MS) {
            self.painted.pop_front();
        }
        let whole = self.fullscreen;
        let around = self.video.as_ref().map(|video| video.area).or(self.place);
        if std::mem::take(&mut self.resized) || around.is_some_and(|area| lays_out(changed, area)) {
            self.anew = now;
        }
        let anew = self.anew > 0.0 && now - self.anew < PAGE_ANEW_MS;
        if let Some(video) = &mut self.video {
            if self.anew == now {
                video.seen.clear();
                video.painted.laid_out();
            }
            let area = video.area;
            let quick = self.refresh_hz > 0.0 && video.hz * QUICK > self.refresh_hz;
            let refresh = 1000.0 / self.refresh_hz;
            let capture = video
                .capture(now, changed, paints, whole, refresh, anew)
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
                    self.part = None;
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
            let from = now - (found.beats - 1) as f64 * 1000.0 / found.hz;
            self.video = Some(Video::new(now, &found, self.busy(from, found.beats)));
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
        if let Some(video) = self.video.take() {
            self.place = Some(video.area);
            self.part = video.painted.part;
        }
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
        let mut frames = Vec::new();
        for (at, before) in self.recent.iter().rev() {
            let same = both(before, &cells);
            if f64::from(count(&same)) < least {
                continue;
            }
            beats.push(*at);
            frames.push(before);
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
                let paints: Vec<_> = (self.painted.iter())
                    .filter(|(at, _)| beats[..count].contains(at))
                    .map(|(_, parts)| parts)
                    .collect();
                let part = painted::repeated(&paints, &cells).filter(|_| !self.fullscreen);
                let part = part.map(|part| match self.part {
                    // its player's buttons are shown
                    Some(last)
                        if last.is_in(part)
                            && !painted::grows(last, part, frames[..count].iter().copied()) =>
                    {
                        last
                    }
                    _ => part,
                });
                let (area, sure) = if self.fullscreen {
                    (WINDOW, true)
                } else if let Some(part) = part {
                    (part.cells(), true)
                } else {
                    self.area_of(&frames[..count], area, there.map(|(place, _)| place))
                };
                return Some(Found {
                    area,
                    sure,
                    part,
                    hz,
                    beats: count,
                });
            }
            count -= 1;
        }
        None
    }

    /// The rectangle that most of these frames fill. One that is a part of where the last video was is that video in a
    /// calm shot, unless the page is another one since.
    fn area_of(
        &self,
        frames: &[&Changed],
        last: GridRect,
        place: Option<GridRect>,
    ) -> (GridRect, bool) {
        let mut counts = vec![0; CELLS];
        for changed in frames {
            add(&mut counts, changed);
        }
        let most = largest(&cells_of(&counts, frames.len() as f64 * MOSTLY));
        let solid = most.filter(|(rect, cells)| {
            count(cells) as usize >= SMALLEST && fills(cells, *rect, SOLID)
        });
        let now = self.recent.back().map_or(0.0, |(at, _)| *at);
        let place = place.filter(|_| self.anew == 0.0 || now - self.anew > PAGE_ANEW_MS);
        match (solid, place) {
            (Some((rect, _)), Some(place)) if inside(rect, place) => (place, true),
            (Some((rect, _)), _) => (rect, true),
            (None, Some(place)) => (around(place, last), false),
            (None, None) => {
                let rects = frames.iter().filter_map(|changed| largest(changed));
                let area = rects
                    .filter(|(rect, cells)| rect.overlap(last) >= 0.5 && fills(cells, *rect, FULL))
                    .fold(last, |area, (rect, _)| around(area, rect));
                (area, false)
            }
        }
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
                area: match video.painted.part {
                    Some(part) => Some(part).filter(|part| !part.is_whole()),
                    None => covered(video.area, video.sure).map(Part::from),
                },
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
    fn new(now: f64, found: &Found, busy: Changed) -> Self {
        Self {
            area: found.area,
            sure: found.sure,
            painted: Painted::new(found.part),
            hz: found.hz,
            since: now,
            counted: VecDeque::from([now]),
            broad: Some(now),
            shown: VecDeque::new(),
            usual: 0.0,
            early: 0,
            rushed: VecDeque::new(),
            fade: None,
            next: VecDeque::new(),
            scrolls: VecDeque::new(),
            changes: vec![0; CELLS],
            frames: 0,
            between: NOTHING,
            busy,
            moved: vec![0; CELLS],
            learned: now,
            seen: VecDeque::new(),
            grown: None,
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
        // a film with few pictures is slower than the pace it was found at with a glow around it
        let slow = self.shown.iter().filter(|&&at| now - at < SECOND).count();
        silent
            || seen >= SECOND
                && (recent.count() as f64) < ALIVE * self.hz.min(ALIVE_HZ)
                && (slow as f64) < ALIVE * SLOWEST_HZ
    }

    /// None when the page scrolls.
    fn capture(
        &mut self,
        now: f64,
        changed: &Changed,
        paints: Vec<Part>,
        fullscreen: bool,
        refresh: f64,
        anew: bool,
    ) -> Option<Capture> {
        // a video as large as the window has no page to scroll, only bars its buttons lie on
        if !fullscreen
            && covered(self.area, self.sure).is_some()
            && self.scrolls(now, changed, refresh)
        {
            return None;
        }
        if !fullscreen && surrounds(changed, self.area) {
            self.painted.page(changed);
            return Some(Capture::Page);
        }
        // what is as high as the window may be a page that scrolls
        let fades = (fullscreen || self.area.top > 0 || self.area.bottom < ROWS)
            && self.fades(now, changed, refresh);
        let period = 1000.0 / self.hz;
        let since = self.counted.back().map_or(f64::INFINITY, |last| now - last);
        let cells = f64::from(count(&within(changed, self.area)));
        let inside = f64::from(count(&within(changed, inner(self.area))));
        let shown = self.painted.shows(&paints);
        if shown != Shown::No && inside == 0.0 && cells < f64::from(count(changed)) {
            // the glow around it, painted with the video in it
            self.painted.page(changed);
            return Some(Capture::Page);
        }
        // Windows tells when the video was painted, however little moves in it and however early that is: browsers show
        // the frames of a film up to three refreshes early or late. With something around it painted too, it can be
        // the player's buttons that moved.
        let painted = match shown {
            Shown::Alone => inside > 0.0,
            Shown::WithMore => inside > 0.0 && inside * 2.0 >= self.usual,
            Shown::No => false,
        };
        if painted {
            self.shown.push_back(now);
            while self.shown.front().is_some_and(|&at| now - at > SECOND) {
                self.shown.pop_front();
            }
        }
        // a part of the picture that moves faster than the video is the player's, even where a calm shot moves less
        let most = cells * 3.0 >= self.area.area() as f64;
        let soon = since < EARLY * period;
        if fades && soon && cells > 0.0 {
            self.page(changed);
            return Some(Capture::Page);
        }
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
            if cells == 0.0 || !painted && (soon || self.early > 0 && !quiet) {
                self.early += u32::from(cells > 0.0 && soon);
                self.page(changed);
                return Some(Capture::Page);
            }
            self.usual += (cells - self.usual) * 0.1;
        }
        self.early = 0;
        self.counted.push_back(now);
        while self.counted.front().is_some_and(|&at| now - at > SECOND) {
            self.counted.pop_front();
        }
        self.learn(now, changed, paints, fullscreen, anew);
        Some(Capture::Frame)
    }

    /// Keeps what changed between two frames of the video.
    fn page(&mut self, changed: &Changed) {
        for (between, changed) in self.between.iter_mut().zip(changed) {
            *between |= changed;
        }
    }

    /// Something changes over the video at every refresh and nothing around it does: no page that scrolls.
    fn fades(&mut self, now: f64, changed: &Changed, refresh: f64) -> bool {
        let inside = within(changed, self.area);
        if !self.sure || count(changed) != count(&inside) {
            self.fade = None;
            return false;
        }
        // a spinner, the bar of the time
        if count(&inside) * 4 < self.area.area() as u32 {
            return false;
        }
        let (last, first) = (self.fade)
            .filter(|(last, _)| now - last < FADE_NEXT * refresh)
            .unwrap_or((f64::NEG_INFINITY, now));
        self.fade = Some((now, first));
        now - last < NEXT * refresh && now - first < FADE_MS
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
    fn learn(
        &mut self,
        now: f64,
        changed: &Changed,
        paints: Vec<Part>,
        fullscreen: bool,
        anew: bool,
    ) {
        let between = std::mem::take(&mut self.between);
        if !fullscreen
            && self.painted.frame(paints, changed, &between)
            && let Some(part) = self.painted.part
        {
            self.area = part.cells();
            self.sure = true;
        }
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
        let moving = cells_of(&self.changes, frames * OFTEN);
        let steady = cells_of(&self.changes, frames * MOSTLY);
        self.busy = cells_of(&self.moved, frames * OFTEN);
        self.changes.fill(0);
        self.moved.fill(0);
        self.frames = 0;
        if fullscreen || self.painted.part.is_some() {
            return;
        }
        let solid = largest_from(&steady, &mask(self.area))
            .filter(|(rect, cells)| rect.area() >= SMALLEST && fills(cells, *rect, SOLID))
            .map(|(rect, _)| rect);
        if let Some(rect) = solid.filter(|&rect| !inside(rect, self.area)) {
            let common = within(&mask(rect), self.area);
            let moved = f64::from(count(&common)) < STILL_THERE * self.area.area() as f64;
            self.area = if moved { rect } else { around(self.area, rect) };
            self.sure = true;
            self.seen.clear();
            self.grown = Some(now);
            return;
        }
        let Some(rect) = solid.or_else(|| Some(largest(&within(&moving, self.area))?.0)) else {
            return;
        };
        if self.seen.len() == SHRINK_AFTER {
            self.seen.pop_front();
        }
        self.seen.push_back((rect, solid.is_some()));
        let all = self
            .seen
            .iter()
            .fold(rect, |all, (rect, _)| around(all, *rect));
        let sure = self.seen.iter().all(|(_, solid)| *solid);
        let grown = self.grown.is_some_and(|at| now - at < PAGE_ANEW_MS);
        if all == self.area {
            self.sure |= sure;
        } else if all.area() >= SMALLEST
            && (self.seen.len() == SHRINK_AFTER
                || (anew || grown) && sure && self.seen.len() >= SHRINK_AFTER_PAGE)
        {
            self.area = all;
            self.sure = true;
            self.seen.clear();
        }
    }
}

/// What the output covers for a video there; None is the whole window. A cell more on each side until its edges are sure:
/// one that was missed would show a strip of the video ahead of the rest.
fn covered(area: GridRect, sure: bool) -> Option<GridRect> {
    if sure {
        return ((area.area() as f64) < WHOLE * CELLS as f64).then_some(area);
    }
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

fn fills(cells: &Changed, rect: GridRect, share: f64) -> bool {
    f64::from(count(cells)) >= share * rect.area() as f64
}

fn add(counts: &mut [u16], changed: &Changed) {
    for (cell, times) in counts.iter_mut().enumerate() {
        *times += u16::from(changed[cell / COLS] & 1 << (cell % COLS) != 0);
    }
}

/// The cells that changed at least so many times.
fn cells_of(counts: &[u16], often: f64) -> Changed {
    let mut cells = NOTHING;
    for (cell, &times) in counts.iter().enumerate() {
        if f64::from(times) >= often {
            cells[cell / COLS] |= 1 << (cell % COLS);
        }
    }
    cells
}

/// Whether the page around the video changed, or all of the window where there is hardly a page around it.
fn lays_out(changed: &Changed, video: GridRect) -> bool {
    let all = count(changed) as usize;
    let page = CELLS - video.area();
    if page < SMALLEST {
        return all as f64 >= 0.9 * CELLS as f64;
    }
    let outside = all - count(&within(changed, video)) as usize;
    outside as f64 >= ANEW * page as f64
}

/// Whether something around the video changed and nothing in it: a player's glow, the shadow of its frame. The cells at
/// the edge of the video show both.
fn surrounds(changed: &Changed, video: GridRect) -> bool {
    let all = count(changed);
    let outside = all - count(&within(changed, video));
    outside * 3 >= all && (count(&within(changed, inner(video))) as usize) < SMALLEST_THERE
}

/// Without the cells at its edge.
fn inner(video: GridRect) -> GridRect {
    GridRect {
        left: video.left + 1,
        top: video.top + 1,
        right: video.right - 1,
        bottom: video.bottom - 1,
    }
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

#[cfg(test)]
mod tests;
