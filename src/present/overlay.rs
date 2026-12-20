use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow};
use windows::{
    Win32::Graphics::{
        Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, Fxc::D3DCompile, ID3DBlob},
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
    },
    core::{Interface, PCSTR, s},
};

pub(super) struct Image {
    pub(super) pixels: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) left: u32,
    pub(super) top: u32,
}

const SHADER: &str = r#"
Texture2D overlay : register(t0);
SamplerState nearest : register(s0);
struct Corner { float4 position : SV_Position; float2 uv : TEXCOORD0; };
Corner vs(uint id : SV_VertexID) {
    Corner corner;
    corner.uv = float2(id & 1, id >> 1);
    corner.position = float4(corner.uv.x * 2 - 1, 1 - corner.uv.y * 2, 0, 1);
    return corner;
}
float4 ps(Corner corner) : SV_Target { return overlay.Sample(nearest, corner.uv); }
"#;

fn bytecode(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    let mut blob = None;
    let mut errors = None;
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )
        .map_err(|error| {
            let detail = errors.map_or_else(String::new, |errors: ID3DBlob| {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast(),
                    errors.GetBufferSize(),
                ))
                .into_owned()
            });
            anyhow!("overlay shader: {error} {detail}")
        })?;
        let blob = blob.context("overlay shader: no bytecode")?;
        Ok(
            std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())
                .to_vec(),
        )
    }
}

type Compiled = std::result::Result<(Vec<u8>, Vec<u8>), String>;

fn shaders() -> Result<&'static (Vec<u8>, Vec<u8>)> {
    static SHADERS: OnceLock<Compiled> = OnceLock::new();
    SHADERS
        .get_or_init(|| {
            Ok((
                bytecode(s!("vs"), s!("vs_4_0")).map_err(|error| error.to_string())?,
                bytecode(s!("ps"), s!("ps_4_0")).map_err(|error| error.to_string())?,
            ))
        })
        .as_ref()
        .map_err(|error| anyhow!("{error}"))
}

pub(super) struct Painter {
    device: ID3D11Device,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    blend: ID3D11BlendState,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    texture: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, (u32, u32))>,
    targets: Vec<(usize, ID3D11RenderTargetView)>,
    uploaded: Option<u64>,
}

impl Painter {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        let (vertex_code, pixel_code) = shaders()?;
        unsafe {
            let mut vertex = None;
            device.CreateVertexShader(vertex_code, None, Some(&mut vertex))?;
            let mut pixel = None;
            device.CreatePixelShader(pixel_code, None, Some(&mut pixel))?;
            let mut targets = [D3D11_RENDER_TARGET_BLEND_DESC::default(); 8];
            targets[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(
                &D3D11_BLEND_DESC {
                    RenderTarget: targets,
                    ..Default::default()
                },
                Some(&mut blend),
            )?;
            let mut sampler = None;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_POINT,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
            let mut rasterizer = None;
            device.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut rasterizer),
            )?;
            Ok(Self {
                device: device.clone(),
                vertex: vertex.context("overlay vertex shader")?,
                pixel: pixel.context("overlay pixel shader")?,
                blend: blend.context("overlay blend")?,
                sampler: sampler.context("overlay sampler")?,
                rasterizer: rasterizer.context("overlay rasterizer")?,
                texture: None,
                targets: Vec::new(),
                uploaded: None,
            })
        }
    }

    /// Drop cached backbuffer views. DXGI requires every reference
    /// to the buffers released before ResizeBuffers, and the cache
    /// otherwise holds both of them across a size change.
    pub(super) fn release_targets(&mut self) {
        self.targets.clear();
    }

    pub(super) fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub(super) fn paint(
        &mut self,
        context: &ID3D11DeviceContext,
        target: &ID3D11Texture2D,
        image: &Image,
        version: u64,
    ) -> Result<()> {
        let size = (image.width, image.height);
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        unsafe {
            if self
                .texture
                .as_ref()
                .is_none_or(|(_, _, made)| *made != size)
            {
                let mut texture = None;
                self.device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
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
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut texture),
                )?;
                let texture = texture.context("overlay texture")?;
                let mut view = None;
                self.device
                    .CreateShaderResourceView(&texture, None, Some(&mut view))?;
                self.texture = Some((texture, view.context("overlay view")?, size));
                self.uploaded = None;
            }
            let (texture, view, _) = self.texture.as_ref().unwrap();
            if self.uploaded != Some(version) {
                context.UpdateSubresource(
                    texture,
                    0,
                    None,
                    image.pixels.as_ptr().cast(),
                    image.width * 4,
                    0,
                );
                self.uploaded = Some(version);
            }
            // Two backbuffers alternate; recreating the RTV every present
            // is driver work inside the 1 ms lead.
            let key = target.as_raw() as usize;
            let target_view = match self.targets.iter().find(|(known, _)| *known == key) {
                Some((_, view)) => view.clone(),
                None => {
                    let mut view = None;
                    self.device
                        .CreateRenderTargetView(target, None, Some(&mut view))?;
                    let view = view.context("overlay target")?;
                    if self.targets.len() >= 4 {
                        self.targets.clear();
                    }
                    self.targets.push((key, view.clone()));
                    view
                }
            };
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.PSSetShaderResources(0, Some(&[Some(view.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.RSSetState(&self.rasterizer);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: image.left as f32,
                TopLeftY: image.top as f32,
                Width: size.0 as f32,
                Height: size.1 as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
            context.OMSetBlendState(&self.blend, None, u32::MAX);
            context.OMSetRenderTargets(Some(&[Some(target_view)]), None);
            context.Draw(4, 0);
            context.OMSetRenderTargets(None, None);
            context.PSSetShaderResources(0, Some(&[None]));
        }
        Ok(())
    }
}
