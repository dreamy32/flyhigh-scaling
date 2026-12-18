use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use gpui::{AnyElement, App, RenderImage, div, img, prelude::*, px};
use windows::Win32::{
    Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
    },
    UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW},
};

use super::{
    kit::{Glyph, Icon},
    theme::{color, theme},
};

const READ_SIZE: i32 = 64;

pub(crate) fn app_icon(path: &str, size: f32, cx: &App) -> AnyElement {
    let radius = px((size * 0.22).round());
    match exe_icon(path) {
        Some(icon) => img(icon)
            .size(px(size))
            .flex_shrink_0()
            .rounded(radius)
            .into_any_element(),
        None => {
            let t = theme(cx);
            div()
                .size(px(size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius)
                .bg(color(t.control))
                .child(Icon::new(Glyph::Apps).color(t.muted).size(size * 0.5))
                .into_any_element()
        }
    }
}

fn exe_icon(path: &str) -> Option<Arc<RenderImage>> {
    static ICONS: Mutex<Option<HashMap<String, Option<Arc<RenderImage>>>>> = Mutex::new(None);
    let mut icons = ICONS.lock().unwrap();
    icons
        .get_or_insert_with(Default::default)
        .entry(path.to_owned())
        .or_insert_with(|| read(path).map(Arc::new))
        .clone()
}

fn read(path: &str) -> Option<RenderImage> {
    let mut name = [0_u16; 260];
    let wide: Vec<u16> = path.encode_utf16().collect();
    if wide.len() >= name.len() {
        return None;
    }
    name[..wide.len()].copy_from_slice(&wide);
    let mut icon = [HICON::default()];
    let found =
        unsafe { PrivateExtractIconsW(&name, 0, READ_SIZE, READ_SIZE, Some(&mut icon), None, 0) };
    if found == 0 || found == u32::MAX || icon[0].is_invalid() {
        return None;
    }
    let pixels = unsafe { pixels(icon[0]) };
    unsafe {
        let _ = DestroyIcon(icon[0]);
    }
    let (width, height, pixels) = pixels?;
    let buffer = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(RenderImage::new([image::Frame::new(buffer)]))
}

unsafe fn pixels(icon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = ICONINFO::default();
    unsafe { GetIconInfo(icon, &mut info).ok()? };
    let dc = unsafe { CreateCompatibleDC(None) };
    let color = (!info.hbmColor.is_invalid())
        .then(|| unsafe { read_bitmap(dc, info.hbmColor) })
        .flatten();
    let result = color.map(|(width, height, mut pixels)| {
        if pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
            let mask = unsafe { read_bitmap(dc, info.hbmMask) }
                .filter(|(w, h, _)| (*w, *h) == (width, height));
            for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                pixel[3] = match &mask {
                    Some((_, _, mask)) if mask[index * 4] != 0 => 0,
                    _ => 255,
                };
            }
        }
        (width, height, pixels)
    });
    unsafe {
        let _ = DeleteDC(dc);
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
    }
    result
}

unsafe fn read_bitmap(dc: HDC, bitmap: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut described = BITMAP::default();
    let read = unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut described as *mut BITMAP).cast()),
        )
    };
    let (width, height) = (described.bmWidth, described.bmHeight.abs());
    if read == 0 || width <= 0 || height <= 0 || width > 1024 || height > 1024 {
        return None;
    }
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0_u8; width as usize * height as usize * 4];
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        )
    };
    (lines == height).then_some((width as u32, height as u32, pixels))
}
