use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
    UI::WindowsAndMessaging::{GetClientRect, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
};

use crate::{
    capture::Target,
    gpu_outputs::output_cap,
    preferences::{Generation, Quality},
};

const MIB: f64 = 1_048_576.0;

pub(crate) const RUNTIME: u64 = 13 * 1_048_576;

/// Full-size textures besides the output pool (capture and engine
/// inputs). Calibrated with the pool cap below so the default x4 game
/// estimate is the measured 16 it was before the pool was sized.
const BASE_TEXTURES: f64 = 4.0;
const WARP_TEXTURES: f64 = 10.0;

pub(crate) fn per_source(generation: &Generation, size: (u32, u32)) -> u64 {
    let megapixels = f64::from(size.0) * f64::from(size.1) / 1e6;
    let (network, state) = if generation.warp_only() {
        (0.0, 0.0)
    } else {
        let network = match generation.quality {
            Quality::Fast => 37.0,
            Quality::Normal => 48.0,
            Quality::Maximum if size.0.max(size.1) > 1280 => 131.0 + 17.3 * megapixels,
            Quality::Maximum => 61.0,
        };
        let per_megapixel = if generation.quality == Quality::Maximum {
            7.7
        } else {
            5.8
        };
        (network, per_megapixel * megapixels)
    };
    // The pool may grow to its cap, so estimate that, not the smaller
    // preallocated working set. Content Auto estimates as a game.
    let textures = BASE_TEXTURES
        + output_cap(
            generation,
            generation.content,
            crate::gpu_cost::main_refresh(),
        ) as f64
        + if generation.camera_warp {
            WARP_TEXTURES
        } else {
            0.0
        };
    let textures = textures * 4.0 * megapixels * 1e6 / MIB;
    ((network + state + textures) * MIB) as u64
}

pub(crate) fn capture_size(target: Target) -> Option<(u32, u32)> {
    let rect = match target {
        Target::Window(hwnd) => {
            let mut rect = RECT::default();
            unsafe { GetClientRect(HWND(hwnd as _), &mut rect) }.ok()?;
            rect
        }
        Target::Monitor(monitor) => {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            unsafe { GetMonitorInfoW(HMONITOR(monitor as _), &mut info) }
                .as_bool()
                .then_some(info.rcMonitor)?
        }
    };
    let size = (
        (rect.right - rect.left) as u32,
        (rect.bottom - rect.top) as u32,
    );
    (size.0 > 0 && size.1 > 0).then_some(size)
}

pub(crate) fn screen() -> (u32, u32) {
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    (width.max(1) as u32, height.max(1) as u32)
}

pub(crate) fn text(bytes: u64) -> String {
    let mib = bytes as f64 / MIB;
    if mib < 1000.0 {
        format!("{:.0} MB", (mib / 10.0).round() * 10.0)
    } else {
        let gib = format!("{:.1}", mib / 1024.0);
        format!("{} GB", gib.strip_suffix(".0").unwrap_or(&gib))
    }
}

pub(crate) fn capacity(bytes: u64) -> String {
    let gib = bytes as f64 / MIB / 1024.0;
    if gib >= 2.0 {
        format!("{:.0} GB", gib.round())
    } else {
        text(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_match_what_was_measured() {
        let at = |quality| {
            per_source(
                &Generation {
                    quality,
                    ..Default::default()
                },
                (1920, 1080),
            ) as f64
                / MIB
        };
        let maximum = at(Quality::Maximum) + RUNTIME as f64 / MIB;
        assert!((300.0..340.0).contains(&maximum), "{maximum}");
        assert!(at(Quality::Fast) < at(Quality::Normal));
        assert!(at(Quality::Normal) < at(Quality::Maximum));
        let warp = per_source(
            &Generation {
                camera_warp: true,
                ..Default::default()
            },
            (1920, 1080),
        );
        assert!(warp > per_source(&Generation::default(), (1920, 1080)));
        let video = per_source(
            &Generation {
                content: crate::preferences::Content::Video,
                ..Default::default()
            },
            (1920, 1080),
        );
        assert!(video > per_source(&Generation::default(), (1920, 1080)));
        let x32 = per_source(
            &Generation {
                max_factor: 32,
                ..Default::default()
            },
            (1920, 1080),
        );
        assert!(x32 > per_source(&Generation::default(), (1920, 1080)));
    }

    #[test]
    fn sizes_read_as_task_manager_writes_them() {
        assert_eq!(text(322 * 1_048_576), "320 MB");
        assert_eq!(text(8 * 1024 * 1_048_576), "8 GB");
        assert_eq!(text(2150 * 1_048_576), "2.1 GB");
        assert_eq!(capacity(8_384_413_696), "8 GB");
        assert_eq!(capacity(512 * 1_048_576), "510 MB");
    }
}
