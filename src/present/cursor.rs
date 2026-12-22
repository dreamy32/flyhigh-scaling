use std::{
    collections::BTreeMap,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetObjectW, HBITMAP,
                SelectObject,
            },
        },
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::{
            HiDpi::GetDpiForWindow,
            Magnification::{MagInitialize, MagShowSystemCursor, MagUninitialize},
            WindowsAndMessaging::{
                CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GA_ROOT, GW_HWNDPREV,
                GetAncestor, GetCursorInfo, GetIconInfo, GetWindow, GetWindowRect, HCURSOR,
                ICONINFO, IsWindowVisible, WindowFromPoint,
            },
        },
    },
    core::w,
};

use super::overlay::Image;
use crate::capture::Target;

const ENGAGE_AFTER: Duration = Duration::from_millis(250);
const GIVE_UP_AFTER: Duration = Duration::from_secs(1);
const TRY_AGAIN: Duration = Duration::from_secs(30);
const STALE: Duration = Duration::from_millis(150);
const CHECK: Duration = Duration::from_millis(50);
const KEEP_THREAD: Duration = Duration::from_secs(2);
const LARGEST: i32 = 256;
const PLAIN_SIZE: u32 = 32;

#[derive(Default)]
struct Need {
    holding: Option<Instant>,
    composed: Option<Instant>,
    planes: u32,
    helped: bool,
    retry_at: Option<Instant>,
}

impl Need {
    fn mode(&mut self, mode: i32, now: Instant) {
        if mode == 0 {
            self.composed.get_or_insert(now);
            self.planes = 0;
        } else {
            self.composed = None;
            self.planes += 1;
            if self.planes >= 3 && self.holding.is_some() {
                self.helped = true;
            }
        }
    }

    fn wants(&mut self, possible: bool, now: Instant) -> bool {
        if !possible {
            self.holding = None;
            self.composed = None;
            self.planes = 0;
            return false;
        }
        let composed_for = self
            .composed
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        if self.holding.is_some() {
            if composed_for >= GIVE_UP_AFTER {
                self.holding = None;
                self.composed = None;
                self.helped = false;
                self.retry_at = Some(now + TRY_AGAIN);
            }
        } else if self.retry_at.is_none_or(|at| now >= at)
            && (self.helped || composed_for >= ENGAGE_AFTER)
        {
            self.holding = Some(now);
            self.composed = None;
            self.planes = 0;
        }
        self.holding.is_some()
    }
}

struct Keeper {
    wishes: BTreeMap<u64, Instant>,
    running: bool,
}

static KEEPER: Mutex<Keeper> = Mutex::new(Keeper {
    wishes: BTreeMap::new(),
    running: false,
});
static WAKE: Condvar = Condvar::new();
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

struct Hold(u64);

impl Hold {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    fn renew(&self) {
        let mut keeper = KEEPER.lock().unwrap();
        let first = keeper.wishes.insert(self.0, Instant::now()).is_none();
        if !keeper.running {
            keeper.running = std::thread::Builder::new()
                .name("cursor".into())
                .spawn(keep)
                .is_ok();
        }
        if first {
            WAKE.notify_all();
        }
    }

    fn release(&self) {
        if KEEPER.lock().unwrap().wishes.remove(&self.0).is_some() {
            WAKE.notify_all();
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.release();
    }
}

fn keep() {
    let ready = unsafe { MagInitialize() }.as_bool();
    let mut hidden = false;
    let mut idle_since = Instant::now();
    let mut keeper = KEEPER.lock().unwrap();
    loop {
        if !ready {
            UNAVAILABLE.store(true, Ordering::Relaxed);
            break;
        }
        let now = Instant::now();
        keeper
            .wishes
            .retain(|_, at| now.saturating_duration_since(*at) < STALE);
        let wanted = !keeper.wishes.is_empty();
        if wanted {
            idle_since = now;
        }
        if wanted != hidden {
            if unsafe { MagShowSystemCursor(!wanted) }.as_bool() {
                hidden = wanted;
            } else if wanted {
                UNAVAILABLE.store(true, Ordering::Relaxed);
            }
        }
        if !hidden && now.saturating_duration_since(idle_since) >= KEEP_THREAD {
            break;
        }
        keeper = WAKE.wait_timeout(keeper, CHECK).unwrap().0;
    }
    keeper.running = false;
    if ready {
        unsafe {
            let _ = MagUninitialize();
        }
    }
}

#[derive(Clone)]
pub(super) struct Drawn {
    pub(super) image: Arc<Image>,
    pub(super) version: u64,
    pub(super) at: (i32, i32),
}

struct Shape {
    handle: isize,
    drawn: Option<(Arc<Image>, (i32, i32))>,
    version: u64,
}

pub(super) struct Cursor {
    need: Need,
    hold: Hold,
    shape: Option<Shape>,
    reachable: bool,
    checked: Option<Instant>,
    allowed: bool,
    last: Option<(u64, (i32, i32))>,
}

impl Cursor {
    pub(super) fn new() -> Self {
        Self {
            need: Need::default(),
            hold: Hold::new(),
            shape: None,
            reachable: false,
            checked: None,
            allowed: asked_for(std::env::var("FLYHIGHSCALING_CURSOR").ok().as_deref())
                && plain_size(),
            last: None,
        }
    }

    pub(super) fn mode(&mut self, mode: i32, now: Instant) {
        self.need.mode(mode, now);
    }

    pub(super) fn tick(
        &mut self,
        window: HWND,
        target: Target,
        bounds: RECT,
        frame: Option<(u32, u32)>,
        now: Instant,
    ) -> (Option<Drawn>, bool) {
        let drawn = self.drawn(window, target, bounds, frame, now);
        if drawn.is_some() {
            self.hold.renew();
        } else {
            self.hold.release();
        }
        let key = drawn.as_ref().map(|drawn| (drawn.version, drawn.at));
        let changed = key != self.last;
        self.last = key;
        (drawn, changed)
    }

    fn drawn(
        &mut self,
        window: HWND,
        target: Target,
        bounds: RECT,
        frame: Option<(u32, u32)>,
        now: Instant,
    ) -> Option<Drawn> {
        let size = (
            (bounds.right - bounds.left) as u32,
            (bounds.bottom - bounds.top) as u32,
        );
        let seen = (self.allowed && frame == Some(size) && !UNAVAILABLE.load(Ordering::Relaxed))
            .then(pointer)
            .flatten()
            .filter(|(_, at)| within(*at, bounds));
        let Some((handle, at)) = seen else {
            self.need.wants(false, now);
            self.checked = None;
            return None;
        };
        if self.checked.is_none_or(|checked| {
            now.saturating_duration_since(checked) >= Duration::from_millis(8)
        }) {
            self.reachable = reaches(window, target, at);
            self.checked = Some(now);
        }
        if self
            .shape
            .as_ref()
            .is_none_or(|shape| shape.handle != handle.0 as isize)
        {
            let version = self.shape.as_ref().map_or(0, |shape| shape.version + 1);
            self.shape = Some(Shape {
                handle: handle.0 as isize,
                drawn: picture(handle).ok(),
                version,
            });
        }
        let shape = self.shape.as_ref()?;
        let possible = self.reachable && shape.drawn.is_some();
        if !self.need.wants(possible, now) {
            return None;
        }
        let (image, hotspot) = shape.drawn.as_ref()?;
        Some(Drawn {
            image: image.clone(),
            version: shape.version,
            at: (
                at.x - hotspot.0 - bounds.left,
                at.y - hotspot.1 - bounds.top,
            ),
        })
    }
}

fn asked_for(setting: Option<&str>) -> bool {
    setting == Some("1")
}

fn plain_size() -> bool {
    let mut size = 0_u32;
    let mut length = size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Cursors"),
            w!("CursorBaseSize"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut size).cast()),
            Some(&mut length),
        )
    };
    read.is_err() || size == PLAIN_SIZE
}

fn within(at: POINT, bounds: RECT) -> bool {
    (bounds.left..bounds.right).contains(&at.x) && (bounds.top..bounds.bottom).contains(&at.y)
}

fn pointer() -> Option<(HCURSOR, POINT)> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    (info.flags == CURSOR_SHOWING && !info.hCursor.is_invalid())
        .then_some((info.hCursor, info.ptScreenPos))
}

fn reaches(window: HWND, target: Target, at: POINT) -> bool {
    unsafe {
        if GetDpiForWindow(window) != 96 {
            return false;
        }
        if let Target::Window(raw) = target
            && GetAncestor(WindowFromPoint(at), GA_ROOT) != GetAncestor(HWND(raw as _), GA_ROOT)
        {
            return false;
        }
        let mut above = GetWindow(window, GW_HWNDPREV);
        for _ in 0..256 {
            let Ok(next) = above else {
                return true;
            };
            if next.is_invalid() {
                return true;
            }
            let mut rect = RECT::default();
            if IsWindowVisible(next).as_bool()
                && GetWindowRect(next, &mut rect).is_ok()
                && at.x + PLAIN_SIZE as i32 > rect.left
                && at.x - (PLAIN_SIZE as i32) < rect.right
                && at.y + PLAIN_SIZE as i32 > rect.top
                && at.y - (PLAIN_SIZE as i32) < rect.bottom
            {
                let mut cloaked = 0_u32;
                let _ = DwmGetWindowAttribute(
                    next,
                    DWMWA_CLOAKED,
                    (&raw mut cloaked).cast(),
                    size_of::<u32>() as u32,
                );
                if cloaked == 0 {
                    return false;
                }
            }
            above = GetWindow(next, GW_HWNDPREV);
        }
        false
    }
}

fn picture(cursor: HCURSOR) -> Result<(Arc<Image>, (i32, i32))> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(cursor.into(), &mut info)?;
        let mut mask = BITMAP::default();
        let read = GetObjectW(
            info.hbmMask.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut mask).cast()),
        );
        let colored = !info.hbmColor.is_invalid();
        for bitmap in [info.hbmMask, info.hbmColor] {
            if !bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
            }
        }
        ensure!(read != 0, "no cursor mask");
        let size = (
            mask.bmWidth,
            if colored {
                mask.bmHeight
            } else {
                mask.bmHeight / 2
            },
        );
        ensure!(
            (1..=LARGEST).contains(&size.0) && (1..=LARGEST).contains(&size.1),
            "cursor of {size:?}"
        );
        let black = on_ground(cursor, size, 0, 0)?;
        let white = on_ground(cursor, size, 255, 0)?;
        let moves = on_ground(cursor, size, 0, 1).is_ok_and(|second| second != black);
        ensure!(!moves, "an animated cursor");
        Ok((
            Arc::new(Image {
                pixels: blended(&black, &white, size.0 as usize),
                width: size.0 as u32,
                height: size.1 as u32,
                left: 0,
                top: 0,
            }),
            (info.xHotspot as i32, info.yHotspot as i32),
        ))
    }
}

unsafe fn on_ground(
    cursor: HCURSOR,
    (width, height): (i32, i32),
    ground: u8,
    step: u32,
) -> Result<Vec<u8>> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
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
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            .inspect_err(|_| {
                let _ = DeleteDC(dc);
            })
            .context("cursor bitmap")?;
        let length = (width * height * 4) as usize;
        std::ptr::write_bytes(bits.cast::<u8>(), ground, length);
        let previous = SelectObject(dc, bitmap.into());
        let painted = DrawIconEx(
            dc,
            0,
            0,
            cursor.into(),
            width,
            height,
            step,
            None,
            DI_NORMAL,
        );
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), length).to_vec();
        SelectObject(dc, previous);
        let _ = DeleteObject(HBITMAP(bitmap.0).into());
        let _ = DeleteDC(dc);
        painted.context("cursor drawing")?;
        Ok(pixels)
    }
}

fn blended(black: &[u8], white: &[u8], width: usize) -> Vec<u8> {
    let mut inverted = Vec::new();
    let mut pixels: Vec<u8> = black
        .chunks_exact(4)
        .zip(white.chunks_exact(4))
        .enumerate()
        .flat_map(|(index, (on_black, on_white))| {
            let light = i32::from(on_white[1]) - i32::from(on_black[1]);
            if light < 0 {
                inverted.push(index);
                return [0, 0, 0, 255];
            }
            [on_black[0], on_black[1], on_black[2], 255 - light as u8]
        })
        .collect();
    let height = pixels.len() / 4 / width;
    for index in inverted {
        let (x, y) = (index % width, index / width);
        for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
            for column in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                let at = (row * width + column) * 4;
                if pixels[at + 3] == 0 {
                    pixels[at..at + 4].fill(255);
                }
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn the_cursor_is_taken_only_where_it_forces_composition() {
        let start = Instant::now();
        let mut need = Need::default();
        for ms in 0..1000 {
            need.mode(1, at(start, ms));
            assert!(!need.wants(true, at(start, ms)), "a plane needs nothing");
        }
        need.mode(0, at(start, 1000));
        assert!(!need.wants(true, at(start, 1200)));
        assert!(need.wants(true, at(start, 1250)));
        for ms in 1251..1260 {
            need.mode(1, at(start, ms));
        }
        assert!(need.wants(true, at(start, 1260)));
        assert!(!need.wants(false, at(start, 1300)), "gone or out of reach");
        assert!(need.wants(true, at(start, 1301)), "it helped: at once");
    }

    #[test]
    fn a_cursor_that_was_not_the_reason_is_given_back() {
        let start = Instant::now();
        let mut need = Need::default();
        need.mode(0, start);
        assert!(need.wants(true, at(start, 250)));
        need.mode(0, at(start, 260));
        assert!(need.wants(true, at(start, 1200)));
        assert!(!need.wants(true, at(start, 1260)));
        need.mode(0, at(start, 1270));
        assert!(!need.wants(true, at(start, 20_000)));
        assert!(need.wants(true, at(start, 31_300)));
    }

    #[test]
    fn a_cursor_keeps_its_edges_and_an_inverting_one_gets_an_outline() {
        let black = [10, 20, 30, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 0];
        let white = [
            10, 20, 30, 0, 255, 255, 255, 0, 255, 255, 255, 0, 0, 0, 0, 0,
        ];
        assert_eq!(
            blended(&black, &white, 4),
            [
                10, 20, 30, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 255
            ]
        );
    }

    #[test]
    fn the_arrow_has_a_picture() {
        use windows::Win32::UI::WindowsAndMessaging::{IDC_ARROW, IDC_IBEAM, LoadCursorW};
        for name in [IDC_ARROW, IDC_IBEAM] {
            let cursor = unsafe { LoadCursorW(None, name) }.unwrap();
            let (image, hotspot) = picture(cursor).unwrap();
            assert!(hotspot.0 < image.width as i32 && hotspot.1 < image.height as i32);
            assert!(image.pixels.chunks_exact(4).any(|pixel| pixel[3] == 255));
        }
    }

    #[test]
    fn the_system_cursor_is_left_alone_unless_asked_for() {
        assert!(!asked_for(None));
        assert!(!asked_for(Some("0")));
        assert!(asked_for(Some("1")));
    }
}
