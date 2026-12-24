//! A swap chain in a window that shows a part of it.
//!
//! The window and the picture stay as large as the source, and a clip says what is seen of them. A window that is resized
//! to the part instead shows its last picture stretched until it has the next one.

use anyhow::Result;
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct3D11::ID3D11Device,
            DirectComposition::{
                DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, DCompositionCreateDevice,
                IDCompositionDevice, IDCompositionEffectGroup, IDCompositionRectangleClip,
                IDCompositionScaleTransform, IDCompositionTarget, IDCompositionVisual,
            },
            Dxgi::{IDXGIDevice, IDXGISwapChain1},
        },
    },
    core::Interface,
};

/// What is seen of the window, in its own pixels, and how.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seen {
    pub(super) part: RECT,
    pub(super) opacity: u8,
    /// Pixels of the window to one of the picture.
    pub(super) scale: (f32, f32),
}

pub(super) struct Layer {
    device: IDCompositionDevice,
    _target: IDCompositionTarget,
    part: IDCompositionVisual,
    clip: IDCompositionRectangleClip,
    effect: IDCompositionEffectGroup,
    scale: IDCompositionScaleTransform,
    seen: Option<Seen>,
}

impl Layer {
    pub(super) fn new(
        window: HWND,
        device: &ID3D11Device,
        swapchain: &IDXGISwapChain1,
    ) -> Result<Self> {
        unsafe {
            let device: IDCompositionDevice =
                DCompositionCreateDevice(&device.cast::<IDXGIDevice>()?)?;
            let target = device.CreateTargetForHwnd(window, true)?;
            let (part, picture) = (device.CreateVisual()?, device.CreateVisual()?);
            let clip = device.CreateRectangleClip()?;
            let effect = device.CreateEffectGroup()?;
            let scale = device.CreateScaleTransform()?;
            picture.SetContent(swapchain)?;
            picture.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
            picture.SetTransform(&scale)?;
            part.SetClip(&clip)?;
            part.AddVisual(&picture, true, None)?;
            target.SetRoot(&part)?;
            Ok(Self {
                device,
                _target: target,
                part,
                clip,
                effect,
                scale,
                seen: None,
            })
        }
    }

    /// Everything changes with the same picture of the desktop.
    pub(super) fn show(&mut self, seen: Seen) -> Result<()> {
        if self.seen == Some(seen) {
            return Ok(());
        }
        unsafe {
            self.clip.SetLeft2(seen.part.left as f32)?;
            self.clip.SetTop2(seen.part.top as f32)?;
            self.clip.SetRight2(seen.part.right as f32)?;
            self.clip.SetBottom2(seen.part.bottom as f32)?;
            self.effect.SetOpacity2(f32::from(seen.opacity) / 255.0)?;
            // one that is not see-through can go to the screen without being composed
            if seen.opacity == 255 {
                self.part.SetEffect(None)?;
            } else {
                self.part.SetEffect(&self.effect)?;
            }
            self.scale.SetScaleX2(seen.scale.0)?;
            self.scale.SetScaleY2(seen.scale.1)?;
            self.device.Commit()?;
        }
        self.seen = Some(seen);
        Ok(())
    }
}
