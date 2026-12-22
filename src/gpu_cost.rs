use std::{collections::HashMap, path::Path, sync::Mutex};

use anyhow::Result;

use crate::{
    framegen::{Pace, Runtime, Stream},
    preferences::{Content, Generation, Model, Quality},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cost {
    pub pair_ms: f32,
    pub mid_ms: f32,
}

const BUDGET: f32 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub asked: u32,
    pub fits: u32,
    pub pair_ms: f32,
    pub mids_ms: f32,
    pub room_ms: f32,
}

pub(crate) fn fit(cost: Cost, asked: u32, source_fps: f32) -> Fit {
    let asked = asked.clamp(1, 32);
    let room_ms = BUDGET * 1000. / source_fps.max(1.);
    let mids = ((room_ms - cost.pair_ms) / cost.mid_ms.max(0.01)).floor();
    let fits = if cost.pair_ms > room_ms {
        1
    } else {
        (mids.max(0.) as u32 + 1).min(asked)
    };
    Fit {
        asked,
        fits,
        pair_ms: cost.pair_ms,
        mids_ms: cost.mid_ms * (asked - 1) as f32,
        room_ms,
    }
}

const FIXED_SHARE: f32 = 0.3;
const AUTO_SHARE: f32 = 0.5;
const AUTO_SCALES: [u32; 3] = [100, 75, 50];

pub(crate) fn at_scale(full: Cost, percent: u32) -> Cost {
    let s = percent.clamp(1, 100) as f32 / 100.;
    let factor = FIXED_SHARE + (1. - FIXED_SHARE) * s * s;
    Cost {
        pair_ms: full.pair_ms * factor,
        mid_ms: full.mid_ms * factor,
    }
}

pub(crate) fn from_scale(cost: Cost, percent: u32) -> Cost {
    let at = at_scale(
        Cost {
            pair_ms: 1.,
            mid_ms: 1.,
        },
        percent,
    );
    Cost {
        pair_ms: cost.pair_ms / at.pair_ms,
        mid_ms: cost.mid_ms / at.mid_ms,
    }
}

pub(crate) fn auto_scale(full: Cost, fps: f32) -> u32 {
    auto_scale_within(full, fps, AUTO_SHARE)
}

pub(crate) fn auto_scale_live(cost: Cost, percent: u32, fps: f32) -> u32 {
    let fps = fps.min(60.);
    let full = from_scale(cost, percent);
    let fits = auto_scale_within(full, fps, AUTO_SHARE);
    if fits >= percent {
        auto_scale_within(full, fps, AUTO_SHARE * 0.8).max(percent)
    } else {
        fits
    }
}

fn auto_scale_within(full: Cost, fps: f32, share: f32) -> u32 {
    let room = BUDGET * 1000. / fps.max(1.) * share;
    AUTO_SCALES
        .into_iter()
        .find(|&percent| {
            let cost = at_scale(full, percent);
            cost.pair_ms + cost.mid_ms <= room
        })
        .unwrap_or(AUTO_SCALES[AUTO_SCALES.len() - 1])
}

static AUTO_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

pub(crate) fn auto_scale_now() -> u32 {
    AUTO_SCALE.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_auto_scale(percent: u32) {
    AUTO_SCALE.store(percent, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Kind {
    quality: Quality,
    model: Model,
}

impl From<Generation> for Kind {
    fn from(generation: Generation) -> Self {
        Self {
            quality: generation.quality,
            model: generation.model,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Estimate {
    pub cost: Option<Cost>,
    pub bytes: u64,
}

static ESTIMATES: Mutex<Option<HashMap<String, Estimate>>> = Mutex::new(None);

fn key(gpu: &str, engine: &str, kind: Kind, (width, height): (u32, u32)) -> String {
    let quarters = (f64::from(width) * f64::from(height) / 250_000.).round();
    let Kind { quality, model } = kind;
    format!(
        "{gpu} FlyHigh {engine} {quality:?} {model:?} {:.2} MP",
        quarters / 4.
    )
}

pub(crate) fn estimated(gpu: &str, engine: &str, kind: Kind, size: (u32, u32)) -> Option<Estimate> {
    let estimates = ESTIMATES.lock().unwrap();
    estimates
        .as_ref()?
        .get(&key(gpu, engine, kind, size))
        .copied()
}

pub(crate) fn known(gpu: &str, engine: &str, kind: Kind, size: (u32, u32)) -> Option<Cost> {
    estimated(gpu, engine, kind, size)?.cost
}

pub(crate) fn remember(gpu: &str, engine: &str, kind: Kind, size: (u32, u32), estimate: Estimate) {
    ESTIMATES
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(key(gpu, engine, kind, size), estimate);
}

pub(crate) fn measure(root: &Path, generation: &Generation, size: (u32, u32)) -> Result<Estimate> {
    let _gpu = crate::session::GENERATION.lock();
    let runtime = Runtime::shared(root, crate::adapters::capture())?;
    let pace = Pace {
        refresh_hz: main_refresh(),
        source_fps: 0.0,
    };
    let mut costs = Stream::estimate(&runtime, size, generation, Content::Game, pace)?;
    if !(costs.pair_ms.is_finite() && costs.mid_ms.is_finite()) {
        let mut stream = Stream::paced(runtime, size, generation, Content::Game, pace)?;
        stream.warm_up()?;
        let measured = stream.measure_costs()?;
        (costs.pair_ms, costs.mid_ms) = (measured.pair_ms, measured.mid_ms);
    }
    let cost = (costs.pair_ms.is_finite() && costs.mid_ms.is_finite()).then_some(Cost {
        pair_ms: costs.pair_ms as f32,
        mid_ms: costs.mid_ms as f32,
    });
    Ok(Estimate {
        cost,
        bytes: costs.bytes,
    })
}

pub(crate) fn main_refresh() -> u32 {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }
        .as_bool()
        .then_some(mode.dmDisplayFrequency)
        .filter(|&hz| hz > 1)
        .unwrap_or(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_scale_keeps_the_size_a_gpu_affords() {
        let cost = |pair_ms, mid_ms| Cost { pair_ms, mid_ms };
        assert_eq!(auto_scale(cost(2.2, 0.38), 60.), 100);
        assert_eq!(auto_scale(cost(4.2, 1.0), 60.), 100);
        assert_eq!(auto_scale(cost(8.0, 1.6), 60.), 75);
        assert_eq!(auto_scale(cost(11.6, 2.9), 60.), 50);
        assert_eq!(auto_scale(cost(37.7, 7.2), 60.), 50);
        assert_eq!(auto_scale(cost(11.6, 2.9), 30.), 100);
        assert_eq!(auto_scale(cost(16.0, 4.0), 30.), 75);
        assert_eq!(auto_scale(cost(16.0, 4.0), 60.), 50);
        let half = at_scale(cost(10., 2.), 50);
        assert!((half.pair_ms - 4.75).abs() < 1e-4 && (half.mid_ms - 0.95).abs() < 1e-4);
        let back = from_scale(half, 50);
        assert!((back.pair_ms - 10.).abs() < 1e-3 && (back.mid_ms - 2.).abs() < 1e-3);
    }

    #[test]
    fn auto_scale_follows_a_running_session_with_room_to_spare() {
        let cost = |pair_ms, mid_ms| Cost { pair_ms, mid_ms };
        assert_eq!(auto_scale_live(cost(9.0, 1.5), 100, 60.), 75);
        let just = at_scale(cost(10.0, 0.6), 50);
        assert_eq!(auto_scale(cost(10.0, 0.6), 60.), 75);
        assert_eq!(auto_scale_live(just, 50, 60.), 50);
        let light = at_scale(cost(4.0, 0.8), 50);
        assert_eq!(auto_scale_live(light, 50, 60.), 100);
        assert_eq!(auto_scale_live(cost(9.0, 1.5), 100, 30.), 100);
        assert_eq!(auto_scale_live(cost(1.6, 1.2), 100, 227.), 100);
    }

    #[test]
    fn the_most_that_fits_the_pacers_budget() {
        let maximum = Cost {
            pair_ms: 5.4,
            mid_ms: 2.3,
        };
        let at_60 = fit(maximum, 8, 60.);
        assert_eq!(at_60.fits, 5);
        assert!((at_60.room_ms - 15.).abs() < 0.01);
        assert!((at_60.mids_ms - 16.1).abs() < 0.01);
        assert_eq!(fit(maximum, 3, 60.).fits, 3, "never past what is asked");
        assert_eq!(
            fit(maximum, 8, 240.).fits,
            1,
            "a pair longer than the interval"
        );
        let normal = Cost {
            pair_ms: 2.2,
            mid_ms: 0.7,
        };
        assert_eq!(fit(normal, 8, 60.).fits, 8);
    }

    #[test]
    #[ignore = "needs a GPU; fills it for half a minute"]
    fn fills_the_gpu() {
        let number = |name: &str, default: f64| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(default)
        };
        let frame =
            std::time::Duration::from_secs_f64(number("FLYHIGHSCALING_LOAD_FRAME_MS", 6.) / 1e3);
        let passes =
            crate::test_support::fill_gpu(number("FLYHIGHSCALING_LOAD_SECONDS", 30.), frame);
        println!("{passes:.0} passes a second");
    }

    #[test]
    #[ignore = "needs a GPU and the FlyHigh runtime"]
    fn measures_this_gpu() {
        let root = crate::test_support::engine().root.canonicalize().unwrap();
        let keep_static = std::env::var("FLYHIGHSCALING_BENCH_STATIC").as_deref() != Ok("0");
        for quality in [Quality::Fast, Quality::Normal, Quality::Maximum] {
            let repair = if std::env::var("FLYHIGHSCALING_BENCH_REPAIR").as_deref() == Ok("1") {
                crate::preferences::Repair::Safe
            } else {
                crate::preferences::Repair::Off
            };
            let generation = Generation {
                quality,
                keep_static,
                repair,
                ..Default::default()
            };
            let started = std::time::Instant::now();
            let size = std::env::var("FLYHIGHSCALING_BENCH_SIZE")
                .ok()
                .and_then(|size| {
                    let (w, h) = size.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
                .unwrap_or((1920, 1080));
            let estimate = measure(&root, &generation, size).unwrap();
            let cost = estimate.cost.unwrap();
            println!(
                "{quality:?}: pair {:.2} ms, in-between {:.2} ms, {} MB, x{} of x8 at 60 fps, Auto {}%; took {:?}",
                cost.pair_ms,
                cost.mid_ms,
                estimate.bytes >> 20,
                fit(cost, 8, 60.).fits,
                auto_scale(cost, 60.),
                started.elapsed()
            );
        }
    }
}
