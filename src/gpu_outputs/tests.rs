use super::*;
use std::time::Instant;

#[test]
#[ignore = "requires the extracted FlyHigh release and a GPU"]
fn generated_textures_match_downloads() {
    let runtime = crate::test_support::runtime();
    let size = (1920_u32, 1080_u32);
    let mut stream = Stream::new(
        runtime.clone(),
        size,
        &Default::default(),
        crate::preferences::Content::Game,
    )
    .unwrap();
    let frame = |n: u32| {
        let mut pixels = vec![0_u8; 1920 * 1080 * 4];
        for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (index % 1920) as u32;
            *pixel = if x.abs_diff(300 + n * 48) < 40 {
                [40, 200, 40, 255]
            } else {
                [160, 30, (x % 256) as u8, 255]
            };
        }
        pixels
    };
    let mut outputs = Outputs::new(&runtime, size, None, MAX_CAP).unwrap();
    let (mut download_ms, mut direct_ms, mut rounds) = (0.0, 0.0, 0);
    let mut held = Vec::new();
    for n in 0..12 {
        let slot = stream.write_rgba(&frame(n)).unwrap();
        stream.push(slot, f64::from(n) * 33.3, false).unwrap();
        if n == 0 {
            continue;
        }
        let started = Instant::now();
        let out = stream
            .generate_slot(0.5)
            .unwrap()
            .expect("a generated frame");
        let expected = stream.read(out).unwrap();
        let downloaded = started.elapsed();
        let started = Instant::now();
        let (out, texture) = outputs.take(&mut stream).unwrap().expect("a free texture");
        assert!(stream.generate_into(0.5, out).unwrap());
        outputs.finish().unwrap();
        let direct = started.elapsed();
        if n >= 2 {
            download_ms += downloaded.as_secs_f64() * 1000.0;
            direct_ms += direct.as_secs_f64() * 1000.0;
            rounds += 1;
        }
        let actual = texture.read().unwrap();
        assert!(
            *actual == *expected,
            "frame {n}: the texture holds the downloaded pixels"
        );
        held.push(texture);
    }
    println!(
        "per frame: generated and downloaded {:.2} ms, generated into a texture {:.2} ms; {} textures",
        download_ms / f64::from(rounds),
        direct_ms / f64::from(rounds),
        outputs.len()
    );
    drop(held);
    let before = outputs.len();
    let (out, texture) = outputs.take(&mut stream).unwrap().unwrap();
    stream.generate_into(0.25, out).unwrap();
    outputs.finish().unwrap();
    drop(texture);
    assert_eq!(outputs.len(), before);
}

#[test]
#[ignore = "requires the extracted FlyHigh release and a GPU"]
fn in_betweens_have_no_black_patches() {
    use crate::preferences::{Generation, Model, Quality};
    const CELL: usize = 32;
    let runtime = crate::test_support::runtime();
    let mut failed = Vec::new();
    for (quality, model, size) in [
        (Quality::Normal, Model::Auto, (1920_u32, 1032_u32)),
        (Quality::Maximum, Model::Auto, (1920, 1032)),
        (Quality::Maximum, Model::Auto, (1920, 1080)),
        (Quality::Fast, Model::Auto, (1920, 1032)),
        (Quality::Normal, Model::Light, (1920, 1080)),
        (Quality::Fast, Model::First, (1920, 1080)),
        (Quality::Normal, Model::First, (1920, 1080)),
        (Quality::Maximum, Model::First, (1920, 1032)),
    ] {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let generation = Generation {
            quality,
            model,
            ..Default::default()
        };
        let content = crate::preferences::Content::Game;
        let mut gpu = crate::test_support::Gpu::new();
        let mut stream = Stream::new(runtime.clone(), size, &generation, content).unwrap();
        let mut outputs = Outputs::new(&runtime, size, Some(&gpu.device), MAX_CAP).unwrap();
        let block = |x: usize, y: usize, size: usize| {
            let n = (x / size).wrapping_mul(0x9E37_79B1) ^ (y / size).wrapping_mul(0x85EB_CA77);
            (n ^ (n >> 13)).wrapping_mul(0xC2B2_AE35) >> 7 & 63
        };
        let frame = |shift: usize| {
            let mut pixels = vec![255_u8; width * height * 4];
            for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (index % width, index / width);
                *pixel = if x < 300 && y < 120 {
                    [210, 210, 210, 255]
                } else {
                    let light = 70 + block(x + shift, y, 24) + block(x + shift, y, 5);
                    [light as u8, (light + 20) as u8, (light + 40) as u8, 255]
                };
            }
            pixels
        };
        let mut slots = std::collections::HashMap::new();
        let mut kept = std::collections::VecDeque::new();
        let (mut shift, mut black, mut clear, mut made) = (0, 0, 0, 0);
        for n in 0..40_usize {
            shift += [0, 6, 18, 45, 120, 10, 0, 70][n / 5];
            let Some(texture) = gpu.capture(size, &frame(shift)) else {
                continue;
            };
            let slot = *slots
                .entry(texture.id)
                .or_insert_with(|| stream.import_d3d11(texture.handle()).unwrap());
            stream.push(slot, n as f64 * 16.7, false).unwrap();
            kept.push_back(texture);
            if kept.len() > 4 {
                kept.pop_front();
            }
            if kept.len() < 2 {
                continue;
            }
            for t in [0.25, 0.5, 0.75] {
                let (out, texture) = outputs.take(&mut stream).unwrap().expect("a texture");
                if !stream.generate_into(t, out).unwrap() {
                    continue;
                }
                outputs.finish().unwrap();
                let pixels = texture.read().unwrap();
                made += 1;
                clear += usize::from(pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255));
                let dark = (0..height / CELL)
                    .flat_map(|y| (0..width / CELL).map(move |x| (x * CELL, y * CELL)))
                    .filter(|&(left, top)| {
                        let sum: usize = (0..CELL)
                            .flat_map(|y| (0..CELL).map(move |x| (left + x, top + y)))
                            .map(|(x, y)| usize::from(pixels[(y * width + x) * 4 + 1]))
                            .sum();
                        sum < 40 * CELL * CELL
                    })
                    .count();
                if dark > 0 {
                    black += 1;
                    if black <= 3 {
                        println!("  frame {n} t {t}: {dark} black cells");
                    }
                }
            }
        }
        println!(
            "{quality:?} {width}x{height} {} {:?}: {made} made, {black} with black, {clear} not opaque",
            stream.model(),
            stream.network()
        );
        if black + clear > 0 || made == 0 {
            failed.push(format!("{quality:?} {width}x{height}"));
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn pool_cap_follows_the_pacer_queue() {
    let at = |ceiling, content| {
        let generation = Generation {
            max_factor: ceiling,
            factor: 2,
            ..Default::default()
        };
        (
            queue_capacity(&generation, content, 0),
            output_cap(&generation, content, 0),
        )
    };
    assert_eq!(at(2, Content::Game), (6, 14));
    assert_eq!(at(4, Content::Game), (6, 14));
    assert_eq!(at(32, Content::Game), (34, 42));
    assert_eq!(at(4, Content::Video), (24, 32));
    assert_eq!(at(32, Content::Video), (40, MAX_CAP));
    assert_eq!(at(4, Content::Auto), at(4, Content::Game));
    for ceiling in [1, 2, 3, 4, 6, 8, 12, 16, 24, 32] {
        for content in [Content::Game, Content::Video, Content::Anime, Content::Auto] {
            let (queue, cap) = at(ceiling, content);
            // keep (queue + 4) + present + warp + in-flight (2)
            assert!(
                queue as usize + 8 <= cap,
                "ceiling {ceiling} {content:?}: queue {queue} cap {cap}"
            );
            assert!(cap <= MAX_CAP);
        }
    }
}
