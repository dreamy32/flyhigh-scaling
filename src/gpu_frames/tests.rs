use super::*;
use crate::test_support::Gpu;

#[test]
fn repeats_are_dropped_and_one_pixel_is_a_change() {
    let mut gpu = Gpu::new();
    let size = (257, 131);
    let mut pixels = vec![30_u8; 257 * 131 * 4];
    let first = gpu.capture(size, &pixels).expect("the first frame is new");
    assert!(gpu.capture(size, &pixels).is_none(), "a repeat");
    pixels[(100 * 257 + 200) * 4 + 1] = 31;
    let changed = gpu
        .capture(size, &pixels)
        .expect("one changed pixel is new");
    assert_ne!(
        first.id, changed.id,
        "the previous frame is still held, so not reused"
    );
    assert_eq!(
        &*changed.read().unwrap(),
        &rgba(&pixels)[..],
        "the copy is exact, as RGBA"
    );

    drop((first, changed));
    for value in 0..20 {
        pixels[0] = value;
        drop(gpu.capture(size, &pixels));
    }
    assert!(gpu.pool.len() <= 3, "pool of {}", gpu.pool.len());
}

#[test]
fn a_change_is_told_by_its_cells() {
    let mut gpu = Gpu::new();
    let size = (1920, 1080);
    let mut pixels = vec![30_u8; 1920 * 1080 * 4];
    gpu.capture(size, &pixels).expect("the first frame is new");
    let mut paint = |x: usize, y: usize, value: u8| {
        pixels[(y * 1920 + x) * 4] = value;
        pixels.clone()
    };
    let mut seen = Vec::new();
    let taskbar = gpu.source(size, &paint(960, 1060, 90));
    let taken = gpu.accept_if(&taskbar, size, size, &mut |cells| {
        seen.push(*cells);
        Counts::Aside
    });
    assert!(matches!(taken, Accepted::Aside | Accepted::Seen(_)));
    let both = gpu.source(size, &paint(5, 5, 90));
    let taken = gpu.accept_if(&both, size, size, &mut |cells| {
        seen.push(*cells);
        Counts::Frame
    });
    assert!(matches!(taken, Accepted::New(_)));
    let mut expected = [0_u32; ROWS];
    expected[17] = 1 << 16;
    assert_eq!(seen[0], expected);
    expected[0] = 1;
    assert_eq!(seen[1], expected, "against the last frame that counted");
    for (picture, counts) in [(&taskbar, Counts::Seen), (&both, Counts::Frame)] {
        gpu.accept_if(picture, size, size, &mut |cells| {
            seen.push(*cells);
            counts
        });
    }
    let mut corner = [0_u32; ROWS];
    corner[0] = 1;
    assert_ne!(seen[2], seen[3]);
    assert_eq!(seen[3][0], corner[0], "against the capture before");
}

#[test]
fn a_larger_capture_texture_is_cropped() {
    let mut gpu = Gpu::new();
    let (width, height) = (64_u32, 48_u32);
    let pixels: Vec<u8> = (0..width * height * 4).map(|i| (i % 251) as u8).collect();
    let source = gpu.source((width, height), &pixels);
    let Accepted::New(frame) = gpu.accept(&source, (40, 30)) else {
        panic!("the first frame is new");
    };
    let read = frame.read().unwrap();
    let pixels = rgba(&pixels);
    for y in 0..30 {
        let row = &pixels[(y * width as usize) * 4..][..40 * 4];
        assert_eq!(&read[y * 40 * 4..][..40 * 4], row, "row {y}");
    }
}

#[test]
fn a_full_pool_reports_busy() {
    let mut gpu = Gpu::new();
    gpu.limit = 4;
    let size = (64, 64);
    let mut held = Vec::new();
    let mut pixels = vec![0_u8; 64 * 64 * 4];
    for n in 0..4 {
        pixels[..8].copy_from_slice(&(n as u64).to_le_bytes());
        held.push(gpu.capture(size, &pixels).unwrap());
    }
    let again = gpu.source(size, &pixels);
    assert!(matches!(gpu.accept(&again, size), Accepted::Repeat));
    pixels[0] = 255;
    let source = gpu.source(size, &pixels);
    assert!(matches!(gpu.accept(&source, size), Accepted::Busy));
    ensure_send::<Arc<GpuFrame>>();
}

fn ensure_send<T: Send + Sync>() {}

#[test]
fn swaps_red_and_blue() {
    let mut pixels = vec![1, 2, 3, 4, 10, 20, 30, 40];
    swap_red_blue(&mut pixels);
    assert_eq!(pixels, [3, 2, 1, 4, 30, 20, 10, 40]);
}

fn rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = bgra.to_vec();
    swap_red_blue(&mut rgba);
    rgba
}

#[test]
fn a_half_size_frame_averages_blocks_and_knows_repeats() {
    let mut gpu = Gpu::new();
    let (source_size, size) = ((256_u32, 128_u32), (128_u32, 64_u32));
    let picture = |shift: u8| {
        let mut bgra = vec![0_u8; 256 * 128 * 4];
        for y in 0..128 {
            for x in 0..256 {
                let v = (x / 2) as u8 + shift + if (x + y) % 2 == 0 { 0 } else { 2 };
                bgra[(y * 256 + x) * 4..][..4].copy_from_slice(&[v, v / 2, 200, 255]);
            }
        }
        bgra
    };
    let source = gpu.source(source_size, &picture(0));
    let Accepted::New(frame) = gpu.accept_at(&source, source_size, size) else {
        panic!("the first frame is new");
    };
    assert_eq!(frame.size, size);
    let rgba = frame.read().unwrap();
    for x in [0_usize, 37, 127] {
        let pixel = &rgba[(10 * 128 + x) * 4..][..4];
        assert_eq!(
            (pixel[0], pixel[2]),
            (200, x as u8 + 1),
            "pixel {x}: {pixel:?}"
        );
    }
    let again = gpu.source(source_size, &picture(0));
    assert!(matches!(
        gpu.accept_at(&again, source_size, size),
        Accepted::Repeat
    ));
    let changed = gpu.source(source_size, &picture(4));
    assert!(matches!(
        gpu.accept_at(&changed, source_size, size),
        Accepted::New(_)
    ));
}

fn noise(size: (u32, u32)) -> Vec<u8> {
    (0..size.0 * size.1 * 4)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 23) as u8)
        .collect()
}

fn copied(gpu: &mut Gpu, source: &GpuFrame, size: (u32, u32)) -> Option<Arc<GpuFrame>> {
    match gpu.copy(source, size).expect("the copy queue works") {
        Accepted::New(frame) => Some(frame),
        Accepted::Repeat => None,
        _ => panic!("neither new nor a repeat"),
    }
}

fn copies_exactly_and_finds_one_pixel(size: (u32, u32)) {
    let mut gpu = Gpu::new();
    let mut pixels = noise(size);
    let source = gpu.shared(size, &pixels);
    let first = copied(&mut gpu, &source, size).expect("the first frame is new");
    assert!(first.read().unwrap()[..] == pixels[..], "the copy is exact");
    assert!(copied(&mut gpu, &source, size).is_none(), "a repeat");
    let width = size.0 as usize;
    for (x, y) in [(width - 1, 0), (0, size.1 as usize - 1), (7, 1), (9, 40)] {
        pixels[(y * width + x) * 4 + 1] ^= 1;
        gpu.repaint(&source, &pixels);
        let changed = copied(&mut gpu, &source, size)
            .unwrap_or_else(|| panic!("one pixel at {x}, {y} is new"));
        assert!(changed.read().unwrap()[..] == pixels[..]);
        assert!(copied(&mut gpu, &source, size).is_none(), "then a repeat");
    }
    assert!(gpu.pool.len() <= 3, "pool of {}", gpu.pool.len());
}

#[test]
fn the_copy_queue_copies_exactly_and_finds_one_pixel() {
    copies_exactly_and_finds_one_pixel((1920, 1080));
    copies_exactly_and_finds_one_pixel((257, 131));
}

#[test]
fn the_copy_queue_finds_one_pixel_in_4k() {
    copies_exactly_and_finds_one_pixel((3840, 2160));
}

#[test]
fn the_copy_queue_takes_a_part_of_a_larger_texture() {
    let mut gpu = Gpu::new();
    let pixels = noise((64, 48));
    let source = gpu.shared((64, 48), &pixels);
    let read = copied(&mut gpu, &source, (40, 30)).unwrap().read().unwrap();
    for y in 0..30 {
        assert_eq!(
            &read[y * 160..][..160],
            &pixels[y * 256..][..160],
            "row {y}"
        );
    }
}

#[test]
fn the_copy_queue_knows_a_repeat_from_a_full_pool() {
    let mut gpu = Gpu::new();
    gpu.limit = 4;
    let size = (64, 64);
    let mut pixels = noise(size);
    let source = gpu.shared(size, &pixels);
    let mut held = Vec::new();
    for n in 0..4 {
        pixels[0] = n;
        gpu.repaint(&source, &pixels);
        held.push(copied(&mut gpu, &source, size).unwrap());
    }
    assert!(matches!(gpu.copy(&source, size), Some(Accepted::Repeat)));
    pixels[0] = 200;
    gpu.repaint(&source, &pixels);
    assert!(matches!(gpu.copy(&source, size), Some(Accepted::Busy)));
    held.remove(0);
    assert!(copied(&mut gpu, &source, size).is_some(), "still new");
}

#[test]
fn a_texture_that_is_not_shared_goes_the_old_way() {
    let mut gpu = Gpu::new();
    let pixels = noise((64, 64));
    let source = gpu.source((64, 64), &pixels);
    let copied = gpu
        .frames
        .copy(&gpu.context, &source, (64, 64), &gpu.pool)
        .unwrap();
    assert!(copied.is_none());
}

#[test]
#[ignore = "a measurement; needs a GPU"]
fn a_repeat_costs_this_much_gpu_time() {
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC, D3D11_QUERY_TIMESTAMP,
        D3D11_QUERY_TIMESTAMP_DISJOINT, ID3D11Asynchronous, ID3D11Query,
    };
    const ROUNDS: u32 = 200;
    let source_size = (1920_u32, 1080_u32);
    let mut gpu = Gpu::new();
    let pixels: Vec<u8> = (0..1920 * 1080 * 4).map(|i| (i % 253) as u8).collect();
    let source = gpu.source(source_size, &pixels);
    let query = |kind| {
        let mut query: Option<ID3D11Query> = None;
        unsafe {
            gpu.device
                .CreateQuery(
                    &D3D11_QUERY_DESC {
                        Query: kind,
                        MiscFlags: 0,
                    },
                    Some(&mut query),
                )
                .unwrap();
        }
        query.unwrap()
    };
    let (disjoint, start, end) = (
        query(D3D11_QUERY_TIMESTAMP_DISJOINT),
        query(D3D11_QUERY_TIMESTAMP),
        query(D3D11_QUERY_TIMESTAMP),
    );
    for size in [source_size, (960, 540)] {
        assert!(matches!(
            gpu.accept_at(&source, source_size, size),
            Accepted::New(_) | Accepted::Waiting
        ));
        let _ = gpu.accept_at(&source, source_size, size);
        let context = gpu.context.clone();
        let wall = std::time::Instant::now();
        unsafe {
            context.Begin(&disjoint);
            context.End(&start);
        }
        let input = gpu.frames.input(&context, &source, source_size).unwrap();
        let previous = gpu.frames.previous.as_ref().unwrap().view.clone();
        unsafe {
            context.CSSetShader(&gpu.frames.checker, None);
            context.CSSetSamplers(0, Some(&[Some(gpu.frames.sampler.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(input), Some(previous)]));
            context.CSSetUnorderedAccessViews(
                1,
                1,
                Some([Some(gpu.frames.flag_view.clone())].as_ptr()),
                None,
            );
            for _ in 0..ROUNDS {
                context.Dispatch(size.0.div_ceil(16), size.1.div_ceil(16), 1);
            }
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetUnorderedAccessViews(1, 1, Some([None].as_ptr()), None);
        }
        unsafe {
            context.End(&end);
            context.End(&disjoint);
        }
        let wall = wall.elapsed().as_secs_f64() * 1000. / f64::from(ROUNDS);
        unsafe { context.Flush() };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let read = |query: &ID3D11Query, out: *mut std::ffi::c_void, len: usize| unsafe {
            let query: ID3D11Asynchronous = windows::core::Interface::cast(query).unwrap();
            context.GetData(&query, Some(out), len as u32, 0).unwrap();
        };
        let mut clock = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
        let (mut from, mut to) = (0_u64, 0_u64);
        read(&disjoint, (&raw mut clock).cast(), size_of_val(&clock));
        read(&start, (&raw mut from).cast(), 8);
        read(&end, (&raw mut to).cast(), 8);
        let gpu_ms = (to - from) as f64 / clock.Frequency as f64 * 1000. / f64::from(ROUNDS);
        println!(
            "{} x {}: GPU {gpu_ms:.3} ms a repeat (wall {wall:.3} ms to queue it)",
            size.0, size.1
        );
    }
}
