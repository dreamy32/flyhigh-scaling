//! The rectangles Windows says were painted anew, in the window's own pixels. A browser paints the whole rectangle of a
//! video for each of its frames, whatever moves in it, so the one that comes back frame after frame is the video's.

use std::collections::VecDeque;

use super::{CELLS, FULL, SMALLEST, SMALLEST_THERE, WHOLE, count, mask};
use crate::{
    source_clock::Changed,
    zones::{COLS, GridRect, ROWS},
};

/// A part of a window: pixels of one that is `of` large, or cells of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub of: (u32, u32),
}

impl From<GridRect> for Part {
    fn from(cells: GridRect) -> Self {
        Self {
            left: cells.left as u32,
            top: cells.top as u32,
            right: cells.right as u32,
            bottom: cells.bottom as u32,
            of: (COLS as u32, ROWS as u32),
        }
    }
}

/// Edges this near are the same one: a video between two pixels is painted a pixel wider now and then.
const NEAR: u32 = 2;
/// A smaller rectangle painted alone this often, and with a fifth of the frames, is the video without its glow.
const ALONE: usize = 2;
/// The frames the video's rectangle is taken from while it plays, half a second of a film.
const LATELY: usize = 12;

impl Part {
    /// The same in a picture of `size`, rounded outwards.
    pub(crate) fn pixels(self, size: (u32, u32)) -> (u32, u32, u32, u32) {
        let at = |place: u32, of: u32, size: u32, up: bool| {
            let scaled = u64::from(place) * u64::from(size);
            (if up {
                scaled.div_ceil(u64::from(of))
            } else {
                scaled / u64::from(of)
            }) as u32
        };
        (
            at(self.left, self.of.0, size.0, false),
            at(self.top, self.of.1, size.1, false),
            at(self.right, self.of.0, size.0, true),
            at(self.bottom, self.of.1, size.1, true),
        )
    }

    /// The cells it lies on. Browsers paint a pixel more on each side, which is no reason to take a cell more.
    pub(super) fn cells(self) -> GridRect {
        let first = |place: u32, of: u32, cells: usize| {
            ((u64::from(place) + 1) * cells as u64 / u64::from(of)).min(cells as u64 - 1) as usize
        };
        let last = |place: u32, of: u32, cells: usize| {
            (u64::from(place.saturating_sub(1)) * cells as u64).div_ceil(u64::from(of)) as usize
        };
        let (left, top) = (
            first(self.left, self.of.0, COLS),
            first(self.top, self.of.1, ROWS),
        );
        GridRect {
            left,
            top,
            right: last(self.right, self.of.0, COLS).clamp(left + 1, COLS),
            bottom: last(self.bottom, self.of.1, ROWS).clamp(top + 1, ROWS),
        }
    }

    pub(super) fn is_whole(self) -> bool {
        let area = |(width, height): (u32, u32)| f64::from(width) * f64::from(height);
        let size = (self.right - self.left, self.bottom - self.top);
        area(size) >= 0.98 * area(self.of)
    }

    fn near(self, other: Self) -> bool {
        self.of == other.of
            && self.left.abs_diff(other.left) <= NEAR
            && self.top.abs_diff(other.top) <= NEAR
            && self.right.abs_diff(other.right) <= NEAR
            && self.bottom.abs_diff(other.bottom) <= NEAR
    }

    pub(super) fn around(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
            of: self.of,
        }
    }

    pub(super) fn is_in(self, other: Self) -> bool {
        self.of == other.of
            && self.left + NEAR >= other.left
            && self.top + NEAR >= other.top
            && self.right <= other.right + NEAR
            && self.bottom <= other.bottom + NEAR
    }

    fn size(self) -> u64 {
        u64::from(self.right - self.left) * u64::from(self.bottom - self.top)
    }
}

fn times<'a>(part: Part, frames: impl Iterator<Item = &'a Vec<Part>>) -> usize {
    frames
        .filter(|parts| parts.iter().any(|other| part.near(*other)))
        .count()
}

/// The rectangle painted with more than half of these frames, that changes so many cells with them. A browser that
/// paints all of its window each time says nothing about the video, unless all of it moves.
pub(super) fn repeated(frames: &[&Vec<Part>], changed: &Changed) -> Option<Part> {
    let mut best: Option<(usize, Part)> = None;
    for part in frames.iter().copied().flatten().copied() {
        let cells = part.cells();
        if cells.area() < SMALLEST {
            continue;
        }
        if cells.area() as f64 >= WHOLE * CELLS as f64 {
            let moved = super::both(changed, &mask(cells));
            if f64::from(count(&moved)) < FULL * cells.area() as f64 {
                continue;
            }
        }
        let count = times(part, frames.iter().copied());
        // of two that come as often the smaller one is the video, the larger one has something of the page with it
        if best.is_none_or(|(most, other)| {
            count > most || count == most && !part.near(other) && part.size() < other.size()
        }) {
            best = Some((count, part));
        }
    }
    let (_, whole) = best.filter(|(count, _)| count * 2 > frames.len())?;
    // a glow around the video is painted together with it, but not with each of its frames: then the video is alone
    let alone = (frames.iter().copied().flatten().copied())
        .filter(|part| part.is_in(whole) && !part.near(whole) && part.size() * 2 >= whole.size())
        .filter(|part| times(*part, frames.iter().copied()) >= ALONE.max(frames.len() / 5))
        .min_by_key(|part| part.size());
    let part = alone.unwrap_or(whole);
    Some(
        (frames.iter().copied().flatten())
            .filter(|other| part.near(**other))
            .fold(part, |all, other| all.around(*other)),
    )
}

/// Whether what `to` has more than `from` moves with the video, too: with most of its frames. A player paints all of
/// itself while its buttons are shown, with the black bars next to an upright video, and a glow around the video moves
/// with every other frame at most.
pub(super) fn grows<'a>(from: Part, to: Part, frames: impl Iterator<Item = &'a Changed>) -> bool {
    let (from, mut more) = (mask(from.cells()), mask(to.cells()));
    for (more, from) in more.iter_mut().zip(from) {
        *more &= !from;
    }
    let (mut counts, mut all) = (vec![0; CELLS], 0.0);
    for changed in frames {
        super::add(&mut counts, changed);
        all += 1.0;
    }
    let moved = super::cells_of(&counts, super::MOSTLY * all);
    count(&super::both(&moved, &more)) * 3 >= count(&more)
}

/// Whether all of the video was painted for a capture.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shown {
    No,
    Alone,
    /// In a larger rectangle.
    WithMore,
}

/// What was painted with the last frames of a video, and the cells that changed between them.
#[derive(Default)]
pub(super) struct Painted {
    frames: VecDeque<(Vec<Part>, Changed)>,
    changed: VecDeque<Changed>,
    around: Changed,
    /// The page was laid out anew, for so many frames more: the video may be larger now, however little moves in it.
    anew: usize,
    /// The rectangle of the video.
    pub(super) part: Option<Part>,
}

impl Painted {
    pub(super) fn new(part: Option<Part>) -> Self {
        Self {
            part,
            ..Self::default()
        }
    }

    pub(super) fn shows(&self, paints: &[Part]) -> Shown {
        match self.part {
            Some(video) if paints.iter().any(|part| video.near(*part)) => Shown::Alone,
            Some(video) if paints.iter().any(|part| video.is_in(*part)) => Shown::WithMore,
            _ => Shown::No,
        }
    }

    pub(super) fn laid_out(&mut self) {
        self.anew = 2 * LATELY;
    }

    /// Keeps what changed around the video between two of its frames.
    pub(super) fn page(&mut self, changed: &Changed) {
        for (around, changed) in self.around.iter_mut().zip(changed) {
            *around |= changed;
        }
    }

    /// Takes a frame of the video. True when the video has another rectangle now.
    pub(super) fn frame(&mut self, parts: Vec<Part>, changed: &Changed, between: &Changed) -> bool {
        if self.frames.len() == LATELY {
            self.frames.pop_front();
            self.changed.pop_front();
        }
        self.page(between);
        self.anew = self.anew.saturating_sub(1);
        self.frames
            .push_back((parts, std::mem::take(&mut self.around)));
        self.changed.push_back(*changed);
        if self.frames.len() < LATELY / 2 {
            return false;
        }
        let all: Vec<_> = self.frames.iter().map(|(parts, _)| parts).collect();
        let Some(found) = repeated(&all, changed) else {
            return false;
        };
        if let Some(part) = self.part {
            let without_glow = found.is_in(part) && !part.near(found);
            if part.near(found) || !without_glow && times(part, all.iter().copied()) > 2 {
                return false;
            }
            let elsewhere = self.anew > 0 && times(part, all.iter().copied()) == 0;
            if !elsewhere && part.is_in(found) && !grows(part, found, self.changed.iter()) {
                return false;
            }
            // comments that scroll next to the video and a glow around it are painted with it, but they move between its
            // frames too
            let before = mask(part.cells());
            let mut more = mask(found.cells());
            for (more, before) in more.iter_mut().zip(before) {
                *more &= !before;
            }
            let between = (self.frames.iter())
                .map(|(_, between)| count(&super::both(between, &more)) as usize)
                .filter(|&cells| cells >= SMALLEST_THERE);
            if between.count() * 4 >= self.frames.len() {
                return false;
            }
        }
        self.part = Some(found);
        self.anew = 0;
        self.frames.clear();
        self.changed.clear();
        true
    }
}
