use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use windows::{
    Win32::Graphics::{
        Direct3D::Fxc::D3DCompile,
        Direct3D11::{
            D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_UNORDERED_ACCESS, D3D11_BUFFER_DESC,
            D3D11_QUERY_DESC, D3D11_QUERY_EVENT, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11DeviceContext, ID3D11Query, ID3D11Texture2D,
        },
        Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC,
        },
    },
    core::{BOOL, s},
};

use crate::{
    framegen::Runtime,
    gpu_frames::{Accepted, FramePool, Frames, GpuFrame, hardware_device},
};

pub(crate) fn runtime() -> Arc<Runtime> {
    Runtime::shared(&engine().root.canonicalize().unwrap(), None).unwrap()
}

pub(crate) fn engine() -> crate::framegen::EngineInstallation {
    let root = std::env::var_os("FLYHIGHSCALING_SMOKE_ENGINE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runtime/flyhigh"));
    crate::framegen::EngineInstallation::inspect(&root).unwrap()
}

pub(crate) struct Gpu {
    pub frames: Frames,
    pub pool: FramePool,
    pub limit: usize,
    pub context: ID3D11DeviceContext,
    pub device: ID3D11Device,
}

impl Gpu {
    pub(crate) fn new() -> Self {
        let (device, context) = hardware_device().unwrap();
        Self {
            frames: Frames::new(&device).unwrap(),
            pool: FramePool::default(),
            limit: 48,
            context,
            device,
        }
    }

    pub(crate) fn accept(&mut self, source: &ID3D11Texture2D, size: (u32, u32)) -> Accepted {
        self.accept_at(source, size, size)
    }

    pub(crate) fn accept_at(
        &mut self,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
    ) -> Accepted {
        self.accept_if(source, source_size, size, &mut |_| {
            crate::gpu_frames::Counts::Frame
        })
    }

    pub(crate) fn accept_if(
        &mut self,
        source: &ID3D11Texture2D,
        source_size: (u32, u32),
        size: (u32, u32),
        counts: &mut dyn FnMut(&crate::source_clock::Changed) -> crate::gpu_frames::Counts,
    ) -> Accepted {
        loop {
            match self
                .frames
                .accept(&self.context, source, source_size, size, &self.pool, counts)
                .unwrap()
            {
                Accepted::Busy | Accepted::Waiting => {
                    let wanted = self.pool.wanted().unwrap();
                    if self.pool.keep_only(&wanted.device, wanted.size) >= self.limit {
                        return Accepted::Busy;
                    }
                    let frame = GpuFrame::new(&wanted.device, wanted.size).unwrap();
                    self.pool.add(Arc::new(frame));
                }
                accepted => return accepted,
            }
        }
    }

    pub(crate) fn source(&self, size: (u32, u32), pixels: &[u8]) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: size.0 * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            self.device
                .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
                .unwrap();
        }
        texture.unwrap()
    }

    pub(crate) fn shared(&self, size: (u32, u32), pixels: &[u8]) -> Arc<GpuFrame> {
        let frame = GpuFrame::new(&self.device, size).unwrap();
        self.repaint(&frame, pixels);
        Arc::new(frame)
    }

    pub(crate) fn repaint(&self, frame: &GpuFrame, pixels: &[u8]) {
        unsafe {
            self.context.UpdateSubresource(
                frame.texture(),
                0,
                None,
                pixels.as_ptr().cast(),
                frame.size.0 * 4,
                0,
            );
        }
        frame.read().unwrap();
    }

    pub(crate) fn copy(&mut self, source: &GpuFrame, size: (u32, u32)) -> Option<Accepted> {
        loop {
            match self
                .frames
                .copy(&self.context, source.texture(), size, &self.pool)
                .unwrap()?
            {
                Accepted::Busy | Accepted::Waiting => {
                    let wanted = self.pool.wanted().unwrap();
                    if self.pool.keep_only(&wanted.device, wanted.size) >= self.limit {
                        return Some(Accepted::Busy);
                    }
                    let frame = GpuFrame::new(&wanted.device, wanted.size).unwrap();
                    self.pool.add(Arc::new(frame));
                }
                accepted => return Some(accepted),
            }
        }
    }

    pub(crate) fn capture(&mut self, size: (u32, u32), pixels: &[u8]) -> Option<Arc<GpuFrame>> {
        let source = self.source(size, pixels);
        match self.accept(&source, size) {
            Accepted::New(frame) => Some(frame),
            Accepted::Repeat | Accepted::Aside | Accepted::Seen(_) => None,
            Accepted::Busy | Accepted::Waiting => panic!("the pool ran out"),
        }
    }
}

pub(crate) fn fill_gpu(seconds: f64, frame: Duration) -> f64 {
    const SOURCE: &str = "
        RWTexture2D<float4> output : register(u0);
        cbuffer Work : register(b0) { uint steps; uint3 unused; };
        [numthreads(8, 8, 1)]
        void main(uint3 id : SV_DispatchThreadID) {
            float4 v = float4(id.xy, 1, 1) * 0.001;
            for (uint i = 0; i < steps; i++) {
                v = sin(v) * 0.999 + v.yzwx * 0.5;
            }
            output[id.xy] = v;
        }";
    const SIZE: (u32, u32) = (1920, 1080);
    let (device, context) = hardware_device().unwrap();
    unsafe {
        let mut blob = None;
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            None,
            None,
            None,
            s!("main"),
            s!("cs_5_0"),
            0,
            0,
            &mut blob,
            None,
        )
        .unwrap();
        let blob = blob.unwrap();
        let code = std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
        let mut shader = None;
        device
            .CreateComputeShader(code, None, Some(&mut shader))
            .unwrap();
        let target_desc = D3D11_TEXTURE2D_DESC {
            Width: SIZE.0,
            Height: SIZE.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            ..Default::default()
        };
        let mut target = None;
        device
            .CreateTexture2D(&target_desc, None, Some(&mut target))
            .unwrap();
        let mut view = None;
        device
            .CreateUnorderedAccessView(&target.unwrap(), None, Some(&mut view))
            .unwrap();
        let mut work = None;
        device
            .CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut work),
            )
            .unwrap();
        let work = work.unwrap();
        context.CSSetShader(shader.as_ref(), None);
        context.CSSetUnorderedAccessViews(0, 1, Some(&view), None);
        context.CSSetConstantBuffers(0, Some(&[Some(work.clone())]));
        let query = || {
            let mut query = None;
            device
                .CreateQuery(
                    &D3D11_QUERY_DESC {
                        Query: D3D11_QUERY_EVENT,
                        MiscFlags: 0,
                    },
                    Some(&mut query),
                )
                .unwrap();
            query.unwrap()
        };
        let pass = |steps: u32| {
            let words = [steps, 0, 0, 0];
            context.UpdateSubresource(&work, 0, None, words.as_ptr().cast(), 0, 0);
            context.Dispatch(SIZE.0.div_ceil(8), SIZE.1.div_ceil(8), 1);
            let done: ID3D11Query = query();
            context.End(&done);
            context.Flush();
            done
        };
        let wait = |done: &ID3D11Query| loop {
            let mut finished = BOOL(0);
            let _ = context.GetData(
                done,
                Some((&raw mut finished).cast()),
                size_of::<BOOL>() as u32,
                0,
            );
            if finished.as_bool() {
                break;
            }
            std::thread::yield_now();
        };
        let mut steps = 64_u32;
        for _ in 0..6 {
            let started = Instant::now();
            wait(&pass(steps));
            let took = started.elapsed().as_secs_f64().max(1e-4);
            steps = ((f64::from(steps) * frame.as_secs_f64() / took) as u32).clamp(1, 1 << 20);
        }
        let until = Instant::now() + Duration::from_secs_f64(seconds);
        let mut in_flight = VecDeque::new();
        let mut passes = 0_u64;
        let started = Instant::now();
        let (mut second, mut in_second) = (started, 0);
        while Instant::now() < until {
            in_flight.push_back(pass(steps));
            passes += 1;
            in_second += 1;
            if second.elapsed() >= Duration::from_secs(1) {
                println!("{:.1} s: {in_second}", started.elapsed().as_secs_f64());
                (second, in_second) = (Instant::now(), 0);
            }
            if in_flight.len() >= 2 {
                wait(&in_flight.pop_front().unwrap());
            }
        }
        for done in &in_flight {
            wait(done);
        }
        passes as f64 / started.elapsed().as_secs_f64()
    }
}
