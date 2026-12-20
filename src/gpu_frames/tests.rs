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
        false
    });
    assert!(matches!(taken, Accepted::Aside));
    let both = gpu.source(size, &paint(5, 5, 90));
    let taken = gpu.accept_if(&both, size, size, &mut |cells| {
        seen.push(*cells);
        true
    });
    assert!(matches!(taken, Accepted::New(_)));
    let mut expected = [0_u32; ROWS];
    expected[17] = 1 << 16;
    assert_eq!(seen[0], expected);
    expected[0] = 1;
    assert_eq!(seen[1], expected, "against the last frame that counted");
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
            context.CSSetShader(&gpu.frames.shader, None);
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

/// A mask with one cell set, as a stand-in for "this part changed".
fn cell(row: usize, column: u32) -> Changed {
    let mut mask = [0; ROWS];
    mask[row] = 1 << column;
    mask
}

#[test]
fn decider_first_frame_counts_and_repeats_drop() {
    // A, then A again: the first frame has no reference and counts
    // without asking; the repeat compares equal to the last
    // submitted frame with nothing aside, so it drops, also without
    // asking.
    let mut decider = Decider::default();
    let mut asked = 0;
    let mut counts = |_: &Changed| {
        asked += 1;
        true
    };
    assert_eq!(decider.decide(None, &mut counts), Verdict::New);
    assert_eq!(
        decider.decide(Some([0; ROWS]), &mut counts),
        Verdict::Repeat
    );
    assert_eq!(asked, 0);
}

#[test]
fn decider_aside_accumulates_until_it_counts() {
    // A-B-B where B's change is aside (say a taskbar clock): the
    // second B compares equal to the submitted B, but the aside mask
    // is still outstanding, so it is asked about again instead of
    // dropping as a repeat. Once the quiet escape lets it count, the
    // mask clears and the next B is a plain repeat.
    let mut decider = Decider::default();
    assert_eq!(decider.decide(None, &mut |_| true), Verdict::New);
    let change = cell(17, 16);
    let mut seen = Vec::new();
    let mut refuse = |mask: &Changed| {
        seen.push(*mask);
        false
    };
    assert_eq!(decider.decide(Some(change), &mut refuse), Verdict::Aside);
    assert_eq!(decider.decide(Some([0; ROWS]), &mut refuse), Verdict::Aside);
    assert_eq!(seen, [change, change], "the aside mask is re-asked whole");
    assert_eq!(
        decider.decide(Some([0; ROWS]), &mut |mask| *mask == change),
        Verdict::New,
        "the quiet escape counts the accumulated mask"
    );
    assert_eq!(
        decider.decide(Some([0; ROWS]), &mut |_| panic!("a repeat is not asked")),
        Verdict::Repeat
    );
}

#[test]
fn decider_drift_ors_every_aside_step() {
    // A-B-C, both steps aside in different cells: counts is asked
    // about the union, which is what the synchronous path would see
    // comparing C against the counted A directly.
    let mut decider = Decider::default();
    assert_eq!(decider.decide(None, &mut |_| true), Verdict::New);
    let (first, second) = (cell(0, 1), cell(9, 20));
    assert_eq!(decider.decide(Some(first), &mut |_| false), Verdict::Aside);
    let mut seen = None;
    let verdict = decider.decide(Some(second), &mut |mask| {
        seen = Some(*mask);
        true
    });
    assert_eq!(verdict, Verdict::New);
    let mut union = first;
    union[9] |= second[9];
    assert_eq!(seen, Some(union));
}

#[test]
fn decider_reversion_may_count_an_extra_new() {
    // A-B-A: B was aside, then the picture reverts to the counted A.
    // The OR mask still holds B's cells, so counts may let the
    // reverted frame through as new. That extra New is the one
    // allowed error; a dropped change would not be.
    let mut decider = Decider::default();
    assert_eq!(decider.decide(None, &mut |_| true), Verdict::New);
    let change = cell(4, 4);
    assert_eq!(decider.decide(Some(change), &mut |_| false), Verdict::Aside);
    assert_eq!(decider.decide(Some(change), &mut |_| true), Verdict::New);
}

#[test]
fn decider_reset_forgets_the_aside_mask() {
    // A size change drains and resets: the next frame has no
    // reference, counts unconditionally, and no stale aside cells
    // leak into the new size's comparisons.
    let mut decider = Decider::default();
    assert_eq!(decider.decide(None, &mut |_| true), Verdict::New);
    assert_eq!(
        decider.decide(Some(cell(2, 2)), &mut |_| false),
        Verdict::Aside
    );
    decider.reset();
    assert_eq!(decider.decide(None, &mut |_| false), Verdict::New);
    assert_eq!(
        decider.decide(Some([0; ROWS]), &mut |_| panic!("a repeat is not asked")),
        Verdict::Repeat
    );
}
