use super::*;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0};

#[test]
fn warp_samples_bgra_before_throttling_and_preserves_ring_order() -> Result<()> {
    let mut device = None;
    let mut context = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.context("WARP device")?;
    let ctx = context.context("WARP context")?;
    prepare_shader();
    for bind in [0, D3D11_BIND_SHADER_RESOURCE.0 as u32] {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 259,
            Height: 147,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            ..Default::default()
        };
        let src = texture(&device, &desc)?;
        let mut sampler = Sampler::new(&device, &desc)?.unwrap();
        for frame in 0..3u8 {
            let mut image = Vec::new();
            for y in 0..desc.Height {
                for x in 0..desc.Width {
                    image.extend([x as u8, y as u8, frame, 255]);
                }
            }
            unsafe {
                ctx.UpdateSubresource(&src, 0, None, image.as_ptr().cast(), desc.Width * 4, 0);
            }
            assert!(sampler.submit(&device, &ctx, &src, frame as i64, Instant::now())?);
        }
        assert!(!sampler.submit(&device, &ctx, &src, 9, Instant::now())?);
        unsafe {
            ctx.Flush();
        }
        let start = Instant::now();
        for frame in 0..3u8 {
            let (pixels, pts, _) = loop {
                if let Some(done) = sampler.read_ready(&ctx)? {
                    break done;
                }
                ensure!(start.elapsed().as_secs() < 5, "WARP readback timed out");
                std::thread::yield_now();
            };
            assert_eq!(pts, i64::from(frame));
            let (w, h) = SAMPLE_SIZE;
            for y in 0..h {
                for x in 0..w {
                    let off = ((y * w + x) * 4) as usize;
                    assert_eq!(
                        &pixels[off..off + 4],
                        &[
                            ((2 * x + 1) * desc.Width / (2 * w)) as u8,
                            ((2 * y + 1) * desc.Height / (2 * h)) as u8,
                            frame,
                            255
                        ]
                    );
                }
            }
        }
        assert_eq!(sampler.free.len(), 3);
    }
    Ok(())
}

#[test]
#[ignore = "a measurement; needs a GPU"]
fn a_sampling_costs_this_much() -> Result<()> {
    const ROUNDS: u32 = 300;
    let (device, ctx) = crate::gpu_frames::hardware_device()?;
    prepare_shader();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 1920,
        Height: 1080,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let source = texture(&device, &desc)?;
    let mut sampler = Sampler::new(&device, &desc)?.unwrap();
    let query = |kind| -> Result<ID3D11Query> {
        let mut query = None;
        let desc = D3D11_QUERY_DESC {
            Query: kind,
            MiscFlags: 0,
        };
        unsafe { device.CreateQuery(&desc, Some(&mut query))? };
        query.context("No query")
    };
    let disjoint = query(D3D11_QUERY_TIMESTAMP_DISJOINT)?;
    let (start, end) = (query(D3D11_QUERY_TIMESTAMP)?, query(D3D11_QUERY_TIMESTAMP)?);
    unsafe {
        ctx.Begin(&disjoint);
        ctx.End(&start);
    }
    let wall = Instant::now();
    for n in 0..ROUNDS {
        assert!(sampler.submit(&device, &ctx, &source, i64::from(n), Instant::now())?);
        sampler.free.push(sampler.pending.pop_front().unwrap().0);
    }
    let wall = wall.elapsed().as_secs_f64() * 1000. / f64::from(ROUNDS);
    unsafe {
        ctx.End(&end);
        ctx.End(&disjoint);
        ctx.Flush();
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (mut from, mut to) = (0_u64, 0_u64);
    let mut clock = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
    unsafe {
        ctx.GetData(&start, Some((&raw mut from).cast()), 8, 0)?;
        ctx.GetData(&end, Some((&raw mut to).cast()), 8, 0)?;
        ctx.GetData(
            &disjoint,
            Some((&raw mut clock).cast()),
            size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
            0,
        )?;
    }
    let gpu = (to - from) as f64 / clock.Frequency as f64 * 1000. / f64::from(ROUNDS);
    println!("GPU {gpu:.4} ms a sampling, {wall:.4} ms to queue it");
    Ok(())
}
