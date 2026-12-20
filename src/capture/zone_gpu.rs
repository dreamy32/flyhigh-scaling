use crate::zones::{Observer, SAMPLE_SIZE};
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock, atomic::Ordering},
    time::Instant,
};
use windows::{
    Win32::Graphics::{
        Direct3D::Fxc::D3DCompile,
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
            DXGI_ERROR_WAS_STILL_DRAWING,
        },
    },
    core::{Interface, s},
};

static SHADER: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();

// Channel depth (3) plus the sample being read and the one being observed.
const BUFFERS: usize = 6;

pub(crate) fn prepare_shader() {
    SHADER.get_or_init(|| {
        let source = include_bytes!("zone_samples.hlsl");
        let mut blob = None;
        unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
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
            .map_err(|e| e.to_string())?;
            let blob = blob.ok_or("Missing zone shader bytecode")?;
            Ok(
                std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())
                    .to_vec(),
            )
        }
    });
}

fn texture(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut tex = None;
    unsafe { device.CreateTexture2D(desc, None, Some(&mut tex))? };
    tex.context("No D3D11 texture")
}

fn view(device: &ID3D11Device, tex: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut view = None;
    unsafe { device.CreateShaderResourceView(tex, None, Some(&mut view))? };
    view.context("No D3D11 sampling view")
}

pub(super) struct Sampler {
    pub size: (u32, u32),
    shader: ID3D11ComputeShader,
    output: ID3D11Texture2D,
    output_view: ID3D11UnorderedAccessView,
    input_copy: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    input_view: Option<(usize, ID3D11ShaderResourceView)>,
    free: Vec<ID3D11Texture2D>,
    pending: VecDeque<(ID3D11Texture2D, i64, Instant)>,
    // Readback buffers kept for reuse: a buffer whose only reference is
    // this pool has been consumed by the observer and can be overwritten
    // instead of allocating 36 KB per sample.
    buffers: Vec<Arc<[u8]>>,
}

impl Sampler {
    pub fn new(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<Option<Self>> {
        let Some(binary) = SHADER.get() else {
            return Ok(None);
        };
        let binary = binary.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(
            desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM && desc.SampleDesc.Count == 1,
            "Unsupported zone input format"
        );
        let mut shader = None;
        unsafe { device.CreateComputeShader(binary, None, Some(&mut shader))? };
        let output_desc = D3D11_TEXTURE2D_DESC {
            Width: SAMPLE_SIZE.0,
            Height: SAMPLE_SIZE.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            ..Default::default()
        };
        let output = texture(device, &output_desc)?;
        let mut uav = None;
        unsafe { device.CreateUnorderedAccessView(&output, None, Some(&mut uav))? };
        let staging = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..output_desc
        };
        let free = (0..3)
            .map(|_| texture(device, &staging))
            .collect::<Result<Vec<_>>>()?;
        let input_copy = if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 == 0 {
            let copy = texture(
                device,
                &D3D11_TEXTURE2D_DESC {
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                    ..*desc
                },
            )?;
            let srv = view(device, &copy)?;
            Some((copy, srv))
        } else {
            None
        };
        Ok(Some(Self {
            size: (desc.Width, desc.Height),
            shader: shader.context("No compute shader")?,
            output,
            output_view: uav.context("No zone output view")?,
            free,
            pending: VecDeque::new(),
            input_copy,
            input_view: None,
            buffers: Vec::new(),
        }))
    }

    fn read_ready(
        &mut self,
        ctx: &ID3D11DeviceContext,
    ) -> Result<Option<(Arc<[u8]>, i64, Instant)>> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        // Take a consumed buffer out of the pool before borrowing pending;
        // it goes back on every path that does not hand it to the caller.
        let reused = self
            .buffers
            .iter()
            .position(|buffer| Arc::strong_count(buffer) == 1)
            .map(|at| self.buffers.swap_remove(at));
        let (tex, pts, captured) = self.pending.front().unwrap();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            match ctx.Map(
                tex,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                    if let Some(buffer) = reused {
                        self.buffers.push(buffer);
                    }
                    return Ok(None);
                }
                other => other?,
            }
            let stride = SAMPLE_SIZE.0 as usize * 4;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < stride {
                ctx.Unmap(tex, 0);
                if let Some(buffer) = reused {
                    self.buffers.push(buffer);
                }
                anyhow::bail!("Invalid zone readback pitch");
            }
            let mut bytes = match reused {
                Some(buffer) => buffer,
                None => Arc::<[u8]>::from(vec![0; stride * SAMPLE_SIZE.1 as usize]),
            };
            for (i, row) in Arc::get_mut(&mut bytes)
                .unwrap()
                .chunks_exact_mut(stride)
                .enumerate()
            {
                let src = mapped.pData.cast::<u8>().add(i * mapped.RowPitch as usize);
                std::ptr::copy_nonoverlapping(src, row.as_mut_ptr(), stride);
            }
            ctx.Unmap(tex, 0);
            let result = (bytes.clone(), *pts, *captured);
            if self.buffers.len() < BUFFERS {
                self.buffers.push(bytes);
            }
            self.free.push(self.pending.pop_front().unwrap().0);
            Ok(Some(result))
        }
    }

    fn submit(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        pts: i64,
        captured: Instant,
    ) -> Result<bool> {
        let Some(dst) = self.free.pop() else {
            return Ok(false);
        };
        unsafe {
            let input = if let Some((copy, srv)) = &self.input_copy {
                ctx.CopyResource(copy, source);
                srv.clone()
            } else if let Some((known, srv)) = &self.input_view
                && *known == source.as_raw() as usize
            {
                // The WGC pool reuses one texture; recreating its SRV every
                // sample is pure driver work (as in gpu_frames).
                srv.clone()
            } else {
                let srv = view(device, source)?;
                self.input_view = Some((source.as_raw() as usize, srv.clone()));
                srv
            };
            ctx.CSSetShader(&self.shader, None);
            ctx.CSSetShaderResources(0, Some(&[Some(input)]));
            ctx.CSSetUnorderedAccessViews(
                0,
                1,
                Some([Some(self.output_view.clone())].as_ptr()),
                None,
            );
            ctx.Dispatch(SAMPLE_SIZE.0.div_ceil(8), SAMPLE_SIZE.1.div_ceil(8), 1);
            ctx.CSSetShaderResources(0, Some(&[None]));
            ctx.CSSetUnorderedAccessViews(0, 1, Some([None].as_ptr()), None);
            ctx.CSSetShader(None, None);
            ctx.CopyResource(&dst, &self.output);
        }
        self.pending.push_back((dst, pts, captured));
        Ok(true)
    }

    pub fn sample(
        &mut self,
        frame: &windows_capture::frame::Frame<'_>,
        captured: Instant,
        observer: &Observer,
    ) -> Result<()> {
        let ctx = frame.device_context();
        while let Some((pixels, pts, at)) = self.read_ready(ctx)? {
            observer.offer(Some(pts), self.size, true, at, pixels);
        }
        if let Ok(ts) = frame.timestamp() {
            if !self.submit(
                frame.device(),
                ctx,
                frame.as_raw_texture(),
                ts.Duration,
                captured,
            )? {
                observer.gpu_drops.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            observer.missing_pts.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
