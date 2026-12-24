//! The edges of the output, drawn on it: what it covers at this moment.

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::Direct3D11::{
            ID3D11Device, ID3D11DeviceContext, ID3D11DeviceContext1, ID3D11Texture2D,
        },
    },
    core::Interface,
};

static SHOWN: AtomicBool = AtomicBool::new(false);

pub(crate) fn show(on: bool) {
    SHOWN.store(on, Ordering::Relaxed);
}

pub(super) fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Green around a video that was found in a page, blue around a whole window or monitor.
fn color(part: bool) -> [f32; 4] {
    if part {
        [0.0, 0.9, 0.3, 1.0]
    } else {
        [0.1, 0.55, 1.0, 1.0]
    }
}

/// As wide on the screen whatever the render scale.
fn width(frame_height: u32) -> i32 {
    (frame_height / 360).max(2) as i32
}

fn edges(size: (u32, u32), width: i32) -> [RECT; 4] {
    let (right, bottom) = (size.0 as i32, size.1 as i32);
    let rect = |left, top, right, bottom| RECT {
        left,
        top,
        right,
        bottom,
    };
    let width = width.min(right / 2).min(bottom / 2);
    [
        rect(0, 0, right, width),
        rect(0, bottom - width, right, bottom),
        rect(0, width, width, bottom - width),
        rect(right - width, width, right, bottom - width),
    ]
}

pub(super) fn draw(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    target: &ID3D11Texture2D,
    size: (u32, u32),
    frame_height: u32,
    part: bool,
) -> Result<()> {
    unsafe {
        let mut view = None;
        device.CreateRenderTargetView(target, None, Some(&mut view))?;
        let view = view.context("borders target")?;
        context.cast::<ID3D11DeviceContext1>()?.ClearView(
            &view,
            &color(part),
            Some(&edges(size, width(frame_height))),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_1},
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
    };

    #[test]
    fn they_lie_on_the_edges_and_leave_the_picture() -> Result<()> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device: ID3D11Device = device.context("WARP device")?;
        let context: ID3D11DeviceContext = context.context("WARP context")?;
        let size = (90_u32, 50_u32);
        let texture = |usage, bind: D3D11_BIND_FLAG, access: D3D11_CPU_ACCESS_FLAG| {
            let mut texture = None;
            unsafe {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: size.0,
                        Height: size.1,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: usage,
                        BindFlags: bind.0 as u32,
                        CPUAccessFlags: access.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut texture),
                )?;
            }
            texture.context("texture")
        };
        let target: ID3D11Texture2D = texture(
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET,
            Default::default(),
        )?;
        let copy = texture(
            D3D11_USAGE_STAGING,
            Default::default(),
            D3D11_CPU_ACCESS_READ,
        )?;
        let picture = vec![77_u8; (size.0 * size.1 * 4) as usize];
        for (part, wanted) in [(true, [0, 230, 77]), (false, [26, 140, 255])] {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                context.UpdateSubresource(&target, 0, None, picture.as_ptr().cast(), size.0 * 4, 0);
                draw(&device, &context, &target, size, 1080, part)?;
                context.CopyResource(&copy, &target);
                context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            }
            for y in 0..size.1 {
                for x in 0..size.0 {
                    let pixel: [u8; 4] = unsafe {
                        let at = (y * mapped.RowPitch + x * 4) as usize;
                        mapped.pData.cast::<u8>().add(at).cast::<[u8; 4]>().read()
                    };
                    let edge = x < 3 || y < 3 || x >= size.0 - 3 || y >= size.1 - 3;
                    let same = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 1;
                    if edge {
                        assert!(pixel.iter().zip(&wanted).all(same), "{x} {y}: {pixel:?}");
                    } else {
                        assert_eq!(pixel, [77; 4], "{x} {y}");
                    }
                }
            }
            unsafe { context.Unmap(&copy, 0) };
        }
        Ok(())
    }

    #[test]
    fn they_fit_in_the_smallest_output() {
        for size in [(1, 1), (3, 2), (64, 64)] {
            for edge in edges(size, 6) {
                assert!(
                    edge.left <= edge.right && edge.top <= edge.bottom,
                    "{edge:?}"
                );
                assert!(edge.right <= size.0 as i32 && edge.bottom <= size.1 as i32);
            }
        }
        assert_eq!((width(1080), width(2160), width(300)), (3, 6, 2));
    }
}
