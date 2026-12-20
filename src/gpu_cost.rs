use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Instant,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    framegen::{Runtime, Stream},
    gpu_outputs::Outputs,
    preferences::{Content, Generation, Model, Quality},
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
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
const AUTO_SCALES: [u32; 5] = [100, 75, 50, 35, 25];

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

pub(crate) fn auto_scale(full: Cost, fps: f32, factor: u32) -> u32 {
    auto_scale_within(full, fps, factor, AUTO_SHARE)
}

pub(crate) fn auto_scale_live(cost: Cost, percent: u32, fps: f32, factor: u32) -> u32 {
    let fps = fps.min(120.);
    let full = from_scale(cost, percent);
    let fits = auto_scale_within(full, fps, factor, AUTO_SHARE);
    if fits >= percent {
        auto_scale_within(full, fps, factor, AUTO_SHARE * 0.8).max(percent)
    } else {
        fits
    }
}

fn auto_scale_within(full: Cost, fps: f32, factor: u32, share: f32) -> u32 {
    let room = BUDGET * 1000. / fps.max(1.) * share;
    // A pair is not pair+one mid: at x8 the batch is pair+7 mids,
    // and budgeting for one mid leaves Auto blind to the overload
    // it exists to prevent.
    let mids = factor.saturating_sub(1).max(1) as f32;
    AUTO_SCALES
        .into_iter()
        .find(|&percent| {
            let cost = at_scale(full, percent);
            cost.pair_ms + cost.mid_ms * mids <= room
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

static COSTS: Mutex<Option<HashMap<String, Cost>>> = Mutex::new(None);

fn key(gpu: &str, engine: &str, kind: Kind, (width, height): (u32, u32)) -> String {
    let quarters = (f64::from(width) * f64::from(height) / 250_000.).round();
    let Kind { quality, model } = kind;
    format!(
        "{gpu} FlyHigh {engine} {quality:?} {model:?} {:.2} MP",
        quarters / 4.
    )
}

fn file() -> Option<PathBuf> {
    crate::preferences::path()
        .ok()
        .map(|settings| settings.with_file_name("gpu-costs.json"))
}

fn with_costs<T>(use_them: impl FnOnce(&mut HashMap<String, Cost>) -> T) -> T {
    let mut costs = COSTS.lock().unwrap();
    let costs = costs.get_or_insert_with(|| {
        file()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    });
    use_them(costs)
}

pub(crate) fn known(gpu: &str, engine: &str, kind: Kind, size: (u32, u32)) -> Option<Cost> {
    with_costs(|costs| costs.get(&key(gpu, engine, kind, size)).copied())
}

pub(crate) fn learn(gpu: &str, engine: &str, kind: Kind, size: (u32, u32), cost: Cost) {
    if !(cost.pair_ms > 0. && cost.mid_ms > 0.) {
        return;
    }
    let changed = with_costs(|costs| {
        let key = key(gpu, engine, kind, size);
        let moved = costs.get(&key).is_none_or(|was| {
            (cost.pair_ms - was.pair_ms).abs() > 0.1 * was.pair_ms
                || (cost.mid_ms - was.mid_ms).abs() > 0.1 * was.mid_ms
        });
        if moved {
            let release = format!(" FlyHigh {engine} ");
            costs.retain(|known, _| known.contains(&release));
            costs.insert(key, cost);
        }
        moved
            .then(|| serde_json::to_vec_pretty(costs).ok())
            .flatten()
    });
    if let (Some(bytes), Some(path)) = (changed, file()) {
        let _ = save(&path, &bytes);
    }
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

pub(crate) fn measure(root: &Path, generation: &Generation, size: (u32, u32)) -> Result<Cost> {
    const ROUNDS: usize = 12;
    const MIDS: u32 = 3;
    let _gpu = crate::session::GENERATION.lock();
    let runtime = Runtime::shared(root)?;
    let mut stream = Stream::new(runtime.clone(), size, generation, Content::Game)?;
    let mut outputs = Outputs::new(&runtime, size, None, crate::gpu_outputs::MAX_CAP)?;
    let frames = [0, 1, 2, 3].map(|n| moving_bar(size, n));
    let (mut pairs, mut mids) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS + 3 {
        let slot = stream.write_rgba(&frames[round % frames.len()])?;
        outputs.finish()?;
        let started = Instant::now();
        stream.push(slot, round as f64 * 16.7, false)?;
        outputs.finish()?;
        let paired = started.elapsed();
        if round == 0 {
            continue;
        }
        let started = Instant::now();
        let mut held = Vec::new();
        let mut last = None;
        for i in 1..=MIDS {
            let Some((out, texture)) = outputs.take(&mut stream)? else {
                break;
            };
            stream.generate_into(i as f32 / (MIDS + 1) as f32, out)?;
            held.push(texture);
            last = Some(outputs.mark()?);
        }
        if let Some(mark) = last {
            outputs.wait(mark)?;
        }
        if round >= 3 {
            pairs.push(paired.as_secs_f32() * 1000.);
            mids.push(started.elapsed().as_secs_f32() * 1000. / MIDS as f32);
        }
    }
    let median = |mut values: Vec<f32>| {
        values.sort_by(f32::total_cmp);
        values[values.len() / 2]
    };
    Ok(Cost {
        pair_ms: median(pairs),
        mid_ms: median(mids),
    })
}

fn moving_bar(size: (u32, u32), n: u32) -> Vec<u8> {
    let mut pixels = vec![0_u8; (size.0 * size.1 * 4) as usize];
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (y, x) = (i as u32 / size.0, i as u32 % size.0);
        let value = if x.abs_diff((n * size.0 / 9) % size.0) < size.0 / 30 {
            220
        } else {
            40 + ((y / 16 + x / 16) % 2 * 40) as u8
        };
        pixel[..3].fill(value);
        pixel[3] = 255;
    }
    pixels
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
        assert_eq!(auto_scale(cost(2.2, 0.38), 60., 2), 100);
        assert_eq!(auto_scale(cost(4.2, 1.0), 60., 2), 100);
        assert_eq!(auto_scale(cost(8.0, 1.6), 60., 2), 75);
        assert_eq!(auto_scale(cost(11.6, 2.9), 60., 2), 50);
        assert_eq!(auto_scale(cost(37.7, 7.2), 60., 2), 25);
        assert_eq!(auto_scale(cost(11.6, 2.9), 30., 2), 100);
        assert_eq!(auto_scale(cost(16.0, 4.0), 30., 2), 75);
        assert_eq!(auto_scale(cost(16.0, 4.0), 60., 2), 25);
        // The factor is part of the batch: x8 budgets seven mids.
        assert_eq!(auto_scale(cost(5.0, 1.0), 60., 8), 50);
        assert_eq!(auto_scale(cost(5.0, 1.0), 60., 2), 100);
        let half = at_scale(cost(10., 2.), 50);
        assert!((half.pair_ms - 4.75).abs() < 1e-4 && (half.mid_ms - 0.95).abs() < 1e-4);
        let back = from_scale(half, 50);
        assert!((back.pair_ms - 10.).abs() < 1e-3 && (back.mid_ms - 2.).abs() < 1e-3);
    }

    #[test]
    fn auto_scale_follows_a_running_session_with_room_to_spare() {
        let cost = |pair_ms, mid_ms| Cost { pair_ms, mid_ms };
        assert_eq!(auto_scale_live(cost(9.0, 1.5), 100, 60., 2), 75);
        let just = at_scale(cost(10.0, 0.6), 50);
        assert_eq!(auto_scale(cost(10.0, 0.6), 60., 2), 75);
        assert_eq!(auto_scale_live(just, 50, 60., 2), 50);
        let light = at_scale(cost(4.0, 0.8), 50);
        assert_eq!(auto_scale_live(light, 50, 60., 2), 100);
        assert_eq!(auto_scale_live(cost(9.0, 1.5), 100, 30., 2), 100);
        assert_eq!(auto_scale_live(cost(1.6, 1.2), 100, 227., 2), 100);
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
    fn pair_and_in_between_by_priority() {
        use crate::gpu_priority::{Class, set};
        const SIZE: (u32, u32) = (1920, 1080);
        let rounds: usize = std::env::var("FLYHIGHSCALING_PRIORITY_ROUNDS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(60);
        let runtime = crate::test_support::runtime();
        let generation = Generation {
            quality: Quality::Normal,
            ..Default::default()
        };
        let _gpu = crate::session::GENERATION.lock();
        let mut stream = Stream::new(runtime.clone(), SIZE, &generation, Content::Game).unwrap();
        let mut outputs = Outputs::new(&runtime, SIZE, None, crate::gpu_outputs::MAX_CAP).unwrap();
        let frames = [0, 1, 2, 3].map(|n| moving_bar(SIZE, n));
        let modes: [(&str, &dyn Fn()); 3] = [
            ("normal", &|| set(Class::Normal).unwrap()),
            ("high", &|| set(Class::High).unwrap()),
            ("realtime (FlyHigh)", &|| {
                assert!(runtime.set_gpu_priority(true).unwrap());
            }),
        ];
        let mut round = 0;
        for (name, apply) in modes {
            apply();
            let mut times = Vec::new();
            println!("{name} from {:?}", std::time::SystemTime::now());
            for warm in 0..rounds + 5 {
                let slot = stream.write_rgba(&frames[round % frames.len()]).unwrap();
                round += 1;
                outputs.finish().unwrap();
                let started = Instant::now();
                stream.push(slot, round as f64 * 16.7, false).unwrap();
                if round == 1 {
                    continue;
                }
                let Some((out, _texture)) = outputs.take(&mut stream).unwrap() else {
                    continue;
                };
                stream.generate_into(0.5, out).unwrap();
                outputs.finish().unwrap();
                if warm >= 5 {
                    times.push(started.elapsed().as_secs_f32() * 1000.);
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            times.sort_by(f32::total_cmp);
            let at = |share: f32| times[((times.len() - 1) as f32 * share) as usize];
            println!(
                "{name}: median {:.1} ms, p90 {:.1}, max {:.1} ({} rounds)",
                at(0.5),
                at(0.9),
                at(1.),
                times.len()
            );
        }
        set(Class::Normal).unwrap();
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
            let started = Instant::now();
            let size = std::env::var("FLYHIGHSCALING_BENCH_SIZE")
                .ok()
                .and_then(|size| {
                    let (w, h) = size.split_once('x')?;
                    Some((w.parse().ok()?, h.parse().ok()?))
                })
                .unwrap_or((1920, 1080));
            let cost = measure(&root, &generation, size).unwrap();
            println!(
                "{quality:?}: pair {:.2} ms, in-between {:.2} ms, x{} of x8 at 60 fps, Auto {}%; took {:?}",
                cost.pair_ms,
                cost.mid_ms,
                fit(cost, 8, 60.).fits,
                auto_scale(cost, 60., 8),
                started.elapsed()
            );
        }
    }
}
