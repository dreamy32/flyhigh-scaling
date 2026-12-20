use crate::gpu_frames::GpuFrame;
use anyhow::{Context, Result, ensure};
use std::{
    sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    time::{Duration, Instant},
};
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::DXGI_ERROR_WAS_STILL_DRAWING};

const SIDE: f32 = 128.;
const MOVED_SHARE: f32 = 0.3;
const MOVED_BY: u8 = 10;
const MEMORY: f32 = 40.;
const ENOUGH: u32 = 16;
const EVERY: u32 = 8;
const EDGE_CAP: u8 = 64;
const EDGE: f32 = 12.;
const EDGE_OVER_USUAL: f32 = 2.5;
const LARGEST: f32 = 0.15;
const REACH: f32 = 32.;
const COPY_EVERY: Duration = Duration::from_millis(66);
const GONE_AFTER: u32 = 15;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Shape {
    frame: (u32, u32),
    side: usize,
    covers: Vec<bool>,
}

impl Shape {
    pub(crate) fn frame(&self) -> (u32, u32) {
        self.frame
    }

    fn pixels(&self) -> usize {
        self.covers.iter().filter(|&&covered| covered).count()
    }

    pub(crate) fn describe(&self) -> String {
        let (left, top) = corner(self.frame, self.side);
        let covered = (self.covers.iter().enumerate()).filter(|(_, covered)| **covered);
        let at: Vec<_> = (covered)
            .map(|(at, _)| (left + at % self.side, top + at / self.side))
            .collect();
        let (Some(x), Some(y)) = (
            at.iter()
                .map(|at| at.0)
                .min()
                .zip(at.iter().map(|at| at.0).max()),
            at.iter()
                .map(|at| at.1)
                .min()
                .zip(at.iter().map(|at| at.1).max()),
        ) else {
            return "none in the middle of the picture".into();
        };
        format!(
            "{} pixels, {} × {} at {}, {}",
            at.len(),
            x.1 - x.0 + 1,
            y.1 - y.0 + 1,
            x.0,
            y.0
        )
    }

    pub(crate) fn mask(&self) -> Vec<u8> {
        let width = self.frame.0 as usize;
        let mut mask = vec![0; width * self.frame.1 as usize];
        let (left, top) = corner(self.frame, self.side);
        for (row, covers) in self.covers.chunks_exact(self.side).enumerate() {
            let at = (top + row) * width + left;
            for (pixel, &covered) in mask[at..at + self.side].iter_mut().zip(covers) {
                *pixel = if covered { 255 } else { 0 };
            }
        }
        mask
    }

    fn same(&self, other: &Self) -> bool {
        let differ = (self.covers.iter().zip(&other.covers))
            .filter(|(a, b)| a != b)
            .count();
        differ * 12 <= self.pixels().max(other.pixels())
    }
}

fn side((width, height): (u32, u32)) -> u32 {
    let side = (SIDE * height as f32 / 1080.).round() as u32 / 2 * 2;
    side.clamp(48, 256).min(width).min(height)
}

fn corner((width, height): (u32, u32), side: usize) -> (usize, usize) {
    ((width as usize - side) / 2, (height as usize - side) / 2)
}

struct Finder {
    frame: (u32, u32),
    side: usize,
    last: Vec<[u8; 4]>,
    right: Vec<f32>,
    below: Vec<f32>,
    weight: f32,
    samples: u32,
    seen: Option<Shape>,
    missing: u32,
    found: Option<Shape>,
}

impl Finder {
    fn new(frame: (u32, u32)) -> Self {
        let side = side(frame) as usize;
        Self {
            frame,
            side,
            last: Vec::new(),
            right: vec![0.; side * side],
            below: vec![0.; side * side],
            weight: 0.,
            samples: 0,
            seen: None,
            missing: 0,
            found: None,
        }
    }

    fn sample(&mut self, square: &[[u8; 4]]) -> Option<Shape> {
        if square.len() != self.side * self.side {
            return None;
        }
        if self.last.len() == square.len() {
            let moved = (square.iter().zip(&self.last))
                .filter(|(a, b)| difference(a, b) >= MOVED_BY)
                .count();
            if (moved as f32) < MOVED_SHARE * square.len() as f32 {
                return None;
            }
        }
        self.last.clear();
        self.last.extend_from_slice(square);
        let keep = 1. - 1. / MEMORY;
        self.weight = self.weight * keep + 1.;
        for y in 0..self.side {
            for x in 0..self.side {
                let at = y * self.side + x;
                let edge =
                    |other: usize| f32::from(difference(&square[at], &square[other]).min(EDGE_CAP));
                if x + 1 < self.side {
                    self.right[at] = self.right[at] * keep + edge(at + 1);
                }
                if y + 1 < self.side {
                    self.below[at] = self.below[at] * keep + edge(at + self.side);
                }
            }
        }
        self.samples += 1;
        if self.samples < ENOUGH || !self.samples.is_multiple_of(EVERY) {
            return None;
        }
        self.look()
    }

    fn look(&mut self) -> Option<Shape> {
        let shape = self.closed_in();
        let before = self.seen.replace(shape.clone());
        if !before.is_some_and(|before| before.same(&shape)) {
            return None;
        }
        if shape.pixels() == 0 && self.found.as_ref().is_some_and(|f| f.pixels() > 0) {
            self.missing += 1;
            if self.missing < GONE_AFTER {
                return None;
            }
        }
        self.missing = 0;
        if self.found.as_ref().is_some_and(|found| found.same(&shape)) {
            return None;
        }
        self.found = Some(shape.clone());
        Some(shape)
    }

    fn closed_in(&self) -> Shape {
        let side = self.side;
        let mut usual: Vec<f32> = (self.right.iter().chain(&self.below))
            .map(|sum| sum / self.weight)
            .collect();
        let middle = usual.len() / 2;
        let usual = *usual.select_nth_unstable_by(middle, f32::total_cmp).1;
        let lasting = EDGE.max(usual * EDGE_OVER_USUAL) * self.weight;
        let mut outside = vec![false; side * side];
        let mut open = Vec::new();
        for n in 0..side {
            for at in [n, (side - 1) * side + n, n * side, n * side + side - 1] {
                if !std::mem::replace(&mut outside[at], true) {
                    open.push(at);
                }
            }
        }
        while let Some(at) = open.pop() {
            let (x, y) = (at % side, at / side);
            let mut reach = |other: usize, edge: f32| {
                if edge < lasting && !std::mem::replace(&mut outside[other], true) {
                    open.push(other);
                }
            };
            if x > 0 {
                reach(at - 1, self.right[at - 1]);
            }
            if x + 1 < side {
                reach(at + 1, self.right[at]);
            }
            if y > 0 {
                reach(at - side, self.below[at - side]);
            }
            if y + 1 < side {
                reach(at + side, self.below[at]);
            }
        }
        let mut covers: Vec<bool> = outside.into_iter().map(|outside| !outside).collect();
        keep_near_the_middle(&mut covers, side, REACH * self.frame.1 as f32 / 1080.);
        let pixels = covers.iter().filter(|&&covered| covered).count();
        if pixels as f32 > LARGEST * covers.len() as f32 {
            covers.fill(false);
        }
        Shape {
            frame: self.frame,
            side,
            covers,
        }
    }
}

fn keep_near_the_middle(covers: &mut [bool], side: usize, reach: f32) {
    let middle = (side as f32 - 1.) / 2.;
    let mut seen = vec![false; covers.len()];
    for start in 0..covers.len() {
        if !covers[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let (mut group, mut next, mut near) = (vec![start], 0, false);
        while next < group.len() {
            let (x, y) = (group[next] % side, group[next] / side);
            next += 1;
            near |= (x as f32 - middle).hypot(y as f32 - middle) <= reach;
            for other_y in y.saturating_sub(1)..(y + 2).min(side) {
                for other_x in x.saturating_sub(1)..(x + 2).min(side) {
                    let other = other_y * side + other_x;
                    if covers[other] && !std::mem::replace(&mut seen[other], true) {
                        group.push(other);
                    }
                }
            }
        }
        if !near {
            for at in group {
                covers[at] = false;
            }
        }
    }
}

/// Where the sampled squares are searched. The search itself —
/// edge accumulation over the whole square on every sample, and the
/// flood fill in `look` every eighth — used to run on the capture
/// callback after the frame entered the pipeline, delaying the
/// next frame's delivery for work whose answer is only needed
/// within a few frames. It now runs on its own thread, fed squares
/// in order; a shape comes back through the channel and is picked
/// up on a later frame. If the thread cannot be spawned the search
/// stays inline, exactly as before.
enum Search {
    Side {
        squares: SyncSender<Vec<[u8; 4]>>,
        shapes: Receiver<Shape>,
    },
    Here(Finder),
}

pub(crate) struct Watch {
    frame: (u32, u32),
    side: usize,
    search: Search,
    staging: ID3D11Texture2D,
    copying: bool,
    copied: Option<Instant>,
    square: Vec<[u8; 4]>,
}

impl Watch {
    pub(crate) fn new(frame: &GpuFrame) -> Result<Self> {
        let side = side(frame.size);
        let mut texture = None;
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            frame.texture().GetDesc(&mut desc);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: side,
                Height: side,
                MipLevels: 1,
                ArraySize: 1,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..desc
            };
            frame
                .device()
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
        }
        let search = {
            // A few squares of slack: the search normally finishes
            // long before the next copy lands, and a full queue
            // drops a sample instead of stalling the capture.
            let (squares, incoming) = sync_channel::<Vec<[u8; 4]>>(4);
            let (found, shapes) = sync_channel::<Shape>(4);
            let size = frame.size;
            let spawned = std::thread::Builder::new()
                .name("crosshair".into())
                .spawn(move || {
                    let mut finder = Finder::new(size);
                    while let Ok(square) = incoming.recv() {
                        if let Some(shape) = finder.sample(&square)
                            && found.send(shape).is_err()
                        {
                            break;
                        }
                    }
                });
            match spawned {
                // Detached on purpose: the thread ends when this
                // watch is dropped and the square channel closes.
                Ok(_thread) => Search::Side { squares, shapes },
                Err(_) => Search::Here(Finder::new(frame.size)),
            }
        };
        Ok(Self {
            frame: frame.size,
            side: side as usize,
            search,
            staging: texture.context("No crosshair readback")?,
            copying: false,
            copied: None,
            square: Vec::new(),
        })
    }

    pub(crate) fn fits(&self, frame: &GpuFrame) -> bool {
        self.frame == frame.size
    }

    pub(crate) fn frame(
        &mut self,
        context: &ID3D11DeviceContext,
        frame: &GpuFrame,
        now: Instant,
    ) -> Result<Option<Shape>> {
        // A shape found from an earlier square; if several are
        // waiting only the newest matters, the rest are superseded.
        let mut shape = match &self.search {
            Search::Side { shapes, .. } => shapes.try_iter().last(),
            Search::Here(_) => None,
        };
        if self.copying {
            if !self.read(context)? {
                return Ok(shape);
            }
            self.copying = false;
            match &mut self.search {
                Search::Here(finder) => shape = finder.sample(&self.square).or(shape),
                Search::Side { squares, .. } => {
                    match squares.try_send(std::mem::take(&mut self.square)) {
                        Ok(()) => {}
                        // The search is behind: drop this sample
                        // rather than stall the capture callback.
                        // The finder simply sees one square fewer,
                        // and the buffer comes back for reuse.
                        Err(TrySendError::Full(square)) => self.square = square,
                        Err(TrySendError::Disconnected(_)) => {
                            anyhow::bail!("The crosshair search thread is gone")
                        }
                    }
                }
            }
        }
        if self
            .copied
            .is_none_or(|copied| now.saturating_duration_since(copied) >= COPY_EVERY)
        {
            let side = self.side as u32;
            let (left, top) = corner(frame.size, side as usize);
            let region = D3D11_BOX {
                left: left as u32,
                top: top as u32,
                front: 0,
                right: left as u32 + side,
                bottom: top as u32 + side,
                back: 1,
            };
            unsafe {
                context.CopySubresourceRegion(
                    &self.staging,
                    0,
                    0,
                    0,
                    0,
                    frame.texture(),
                    0,
                    Some(&region),
                );
            }
            self.copying = true;
            self.copied = Some(now);
        }
        Ok(shape)
    }

    fn read(&mut self, context: &ID3D11DeviceContext) -> Result<bool> {
        let side = self.side;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            match context.Map(
                &self.staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(false),
                other => other?,
            }
            let valid = !mapped.pData.is_null() && mapped.RowPitch as usize >= side * 4;
            if valid {
                self.square.clear();
                if self.square.capacity() < side * side {
                    self.square.reserve(side * side);
                }
                for row in 0..side {
                    let row = mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize)
                        .cast::<[u8; 4]>();
                    self.square
                        .extend_from_slice(std::slice::from_raw_parts(row, side));
                }
            }
            context.Unmap(&self.staging, 0);
            ensure!(valid, "Invalid crosshair readback");
        }
        Ok(true)
    }
}

fn difference(a: &[u8; 4], b: &[u8; 4]) -> u8 {
    (a[0].abs_diff(b[0]))
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

#[cfg(test)]
mod tests;
