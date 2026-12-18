use super::*;

const SIDE: usize = 128;
const MIDDLE: usize = SIDE / 2;

fn world(x: usize, y: usize) -> Vec<[u8; 4]> {
    (0..SIDE * SIDE)
        .map(|at| {
            let (block_x, block_y) = ((at % SIDE + x) / 8, (at / SIDE + y) / 8);
            let hash = (block_x as u32).wrapping_mul(0x9E37_79B1)
                ^ (block_y as u32).wrapping_mul(0x85EB_CA77);
            let value = (hash.wrapping_mul(0xC2B2_AE3D) >> 25) as u8;
            [60 + value, 50 + value, 40 + value / 2, 255]
        })
        .collect()
}

fn inverting(x: usize, y: usize) -> impl Fn(usize, usize, [u8; 4]) -> [u8; 4] {
    move |at_x, at_y, [r, g, b, a]| {
        let (dx, dy) = (at_x.wrapping_sub(x - 18), at_y.wrapping_sub(y - 18));
        if (dx < 36 && (16..20).contains(&dy)) || (dy < 36 && (16..20).contains(&dx)) {
            [255 - r, 255 - g, 255 - b, a]
        } else {
            [r, g, b, a]
        }
    }
}

fn green(at_x: usize, at_y: usize, pixel: [u8; 4]) -> [u8; 4] {
    let (dx, dy) = (at_x.abs_diff(MIDDLE), at_y.abs_diff(MIDDLE));
    if (dx < 2 && (5..12).contains(&dy)) || (dy < 2 && (5..12).contains(&dx)) {
        [0, 255, 60, 255]
    } else {
        pixel
    }
}

fn plain(_: usize, _: usize, pixel: [u8; 4]) -> [u8; 4] {
    pixel
}

fn turning(
    finder: &mut Finder,
    from: usize,
    frames: usize,
    overlay: impl Fn(usize, usize, [u8; 4]) -> [u8; 4],
) -> Vec<Shape> {
    (from..from + frames)
        .filter_map(|n| {
            let mut square = world(n * 13, n * 5);
            for (at, pixel) in square.iter_mut().enumerate() {
                *pixel = overlay(at % SIDE, at / SIDE, *pixel);
            }
            finder.sample(&square)
        })
        .collect()
}

fn drawn(overlay: impl Fn(usize, usize, [u8; 4]) -> [u8; 4]) -> Vec<bool> {
    (0..SIDE * SIDE)
        .map(|at| overlay(at % SIDE, at / SIDE, [1, 2, 3, 255]) != [1, 2, 3, 255])
        .collect()
}

#[test]
fn the_crosshair_is_found_to_the_pixel() {
    for y in [MIDDLE, MIDDLE + 15] {
        let mut finder = Finder::new((1920, 1080));
        let found = turning(&mut finder, 0, 80, inverting(MIDDLE, y));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].covers, drawn(inverting(MIDDLE, y)));
    }
    let found = turning(&mut Finder::new((1920, 1080)), 0, 80, green);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].covers, drawn(green));
}

#[test]
fn a_game_without_a_crosshair_gets_an_empty_mask() {
    let found = turning(&mut Finder::new((1920, 1080)), 0, 80, plain);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].pixels(), 0);
    assert!(found[0].mask().iter().all(|&pixel| pixel == 0));
}

#[test]
fn what_stands_away_from_the_middle_is_left_out() {
    let text = |x: usize, y: usize, pixel| {
        if (4..14).contains(&y) && (30..90).contains(&x) && x % 6 < 3 {
            [255, 255, 255, 255]
        } else {
            green(x, y, pixel)
        }
    };
    let found = turning(&mut Finder::new((1920, 1080)), 0, 80, text);
    assert_eq!(found.last().unwrap().covers, drawn(green));
}

#[test]
fn a_still_picture_says_nothing() {
    let mut finder = Finder::new((1920, 1080));
    let square = world(0, 0);
    assert!((0..300).all(|_| finder.sample(&square).is_none()));
}

#[test]
fn a_crosshair_hidden_for_a_moment_is_kept() {
    let mut finder = Finder::new((1920, 1080));
    assert_eq!(turning(&mut finder, 0, 80, green).len(), 1);
    assert!(turning(&mut finder, 80, 100, plain).is_empty());
    assert!(turning(&mut finder, 180, 100, green).is_empty());
    let other = turning(&mut finder, 280, 200, inverting(MIDDLE, MIDDLE));
    assert_eq!(
        other.last().unwrap().covers,
        drawn(inverting(MIDDLE, MIDDLE))
    );
    let none = turning(&mut finder, 480, 400, plain);
    assert_eq!(none.last().unwrap().pixels(), 0);
}

#[test]
fn the_mask_puts_the_shape_in_the_middle_of_the_frame() {
    for frame in [(1920, 1080), (1600, 852), (3840, 2160), (640, 360)] {
        let side = side(frame) as usize;
        let mut covers = vec![false; side * side];
        covers[side / 2 * side + side / 2] = true;
        let shape = Shape {
            frame,
            side,
            covers,
        };
        let mask = shape.mask();
        assert_eq!(mask.len(), (frame.0 * frame.1) as usize);
        let at = (frame.1 / 2 * frame.0 + frame.0 / 2) as usize;
        assert_eq!(mask[at], 255, "{frame:?}");
        assert_eq!(mask.iter().filter(|&&pixel| pixel != 0).count(), 1);
    }
}

#[test]
#[ignore = "needs a GPU"]
fn the_crosshair_is_found_in_textures() {
    let (device, context) = crate::gpu_frames::hardware_device().unwrap();
    let frame = (1280_usize, 720_usize);
    let picture = GpuFrame::new(&device, (frame.0 as u32, frame.1 as u32)).unwrap();
    let mut watch = Watch::new(&picture).unwrap();
    let side = watch.finder.side;
    let (left, top) = corner(picture.size, side);
    let mut found = Vec::new();
    let start = Instant::now();
    for n in 0..120 {
        let square = world(n * 13, n * 5);
        let mut pixels = vec![[0_u8, 0, 0, 255]; frame.0 * frame.1];
        for y in 0..side {
            for x in 0..side {
                let (from_x, from_y) = (x + MIDDLE - side / 2, y + MIDDLE - side / 2);
                pixels[(top + y) * frame.0 + left + x] =
                    green(from_x, from_y, square[from_y * SIDE + from_x]);
            }
        }
        unsafe {
            context.UpdateSubresource(
                picture.texture(),
                0,
                None,
                pixels.as_ptr().cast(),
                frame.0 as u32 * 4,
                0,
            );
        }
        let now = start + COPY_EVERY * n as u32;
        found.extend(watch.frame(&context, &picture, now).unwrap());
        unsafe { context.Flush() };
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(found.len(), 1);
    println!("{}", found[0].describe());
    let drawn = drawn(green).iter().filter(|&&covered| covered).count();
    assert_eq!(found[0].pixels(), drawn);
}

#[test]
#[ignore = "reads a recording named by FLYHIGHSCALING_TEST_CROSSHAIR"]
fn a_recorded_game_s_crosshair() {
    let path = std::env::var("FLYHIGHSCALING_TEST_CROSSHAIR").unwrap();
    let bytes = std::fs::read(path).unwrap();
    let mut finder = Finder::new((1920, 1080));
    let start = std::time::Instant::now();
    let mut frames = 0;
    for (n, square) in bytes.chunks_exact(128 * 128 * 4).enumerate() {
        frames += 1;
        if let Some(shape) = finder.sample(square.as_chunks::<4>().0) {
            println!(
                "frame {n}, sample {}: {} pixels",
                finder.samples,
                shape.pixels()
            );
            print(&shape);
        }
    }
    println!(
        "{frames} frames, {} counted, {:.3} ms a frame",
        finder.samples,
        start.elapsed().as_secs_f64() * 1000. / f64::from(frames)
    );
}

fn print(shape: &Shape) {
    let at = |x: usize, y: usize| shape.covers[y * shape.side + x];
    let rows: Vec<_> = (0..shape.side)
        .filter(|&y| (0..shape.side).any(|x| at(x, y)))
        .collect();
    let columns: Vec<_> = (0..shape.side)
        .filter(|&x| (0..shape.side).any(|y| at(x, y)))
        .collect();
    let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) else {
        return;
    };
    println!("  from ({}, {top})", columns[0]);
    for y in top..=bottom {
        let row: String = (columns[0]..=columns[columns.len() - 1])
            .map(|x| if at(x, y) { '#' } else { '.' })
            .collect();
        println!("  {row}");
    }
}
