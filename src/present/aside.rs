use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::{GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo, GetWindowRect},
};

use crate::capture::Target;

const AFTER_MOVE: Duration = Duration::from_millis(250);
const NOTHING_MADE: Duration = Duration::from_secs(10);
const STILL: Duration = Duration::from_millis(500);
pub(super) const FADE: Duration = Duration::from_millis(120);
const BACK_WITHIN: Duration = Duration::from_millis(500);
const BACK_FRAMES: usize = 5;

pub(super) struct Aside {
    moved: Option<Instant>,
    made: VecDeque<Instant>,
    native_since: Option<Instant>,
    last_native: Instant,
    idle: bool,
    shown: f32,
    at: Instant,
}

impl Aside {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            moved: None,
            made: VecDeque::new(),
            native_since: None,
            last_native: now,
            idle: false,
            shown: 1.0,
            at: now,
        }
    }

    /// Nothing to generate for: out of the way at once, until new frames come steadily again.
    pub(super) fn leave(&mut self) {
        self.idle = true;
        self.shown = 0.0;
        self.made.clear();
    }

    /// Back at once: what it shows is what is there already.
    pub(super) fn join(&mut self) {
        self.shown = 1.0;
    }

    pub(super) fn moving(&mut self, now: Instant) {
        self.moved = Some(now);
    }

    pub(super) fn made(&mut self, now: Instant) {
        self.native_since = None;
        self.made.push_back(now);
        if self.made.len() > BACK_FRAMES {
            self.made.pop_front();
        }
    }

    pub(super) fn native(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_native) > STILL {
            self.native_since = None;
        }
        self.last_native = now;
        self.native_since.get_or_insert(now);
    }

    pub(super) fn alpha(&mut self, aside: bool, now: Instant) -> u8 {
        let step = now.saturating_duration_since(self.at).as_secs_f32() / FADE.as_secs_f32();
        self.at = now;
        self.shown = if !aside {
            (self.shown + step).min(1.0)
        } else if self.dragged(now) {
            0.0
        } else {
            (self.shown - step).max(0.0)
        };
        (self.shown * 255.0).round() as u8
    }

    fn dragged(&self, now: Instant) -> bool {
        self.moved
            .is_some_and(|moved| now.saturating_duration_since(moved) < AFTER_MOVE)
    }

    pub(super) fn now(&mut self, now: Instant) -> bool {
        let steady = self.made.len() == BACK_FRAMES
            && now.saturating_duration_since(self.made[0]) <= BACK_WITHIN;
        if steady {
            self.idle = false;
        } else if now.saturating_duration_since(self.last_native) <= STILL
            && self
                .native_since
                .is_some_and(|since| now.saturating_duration_since(since) >= NOTHING_MADE)
        {
            self.idle = true;
        }
        self.idle || self.dragged(now)
    }
}

pub(super) fn window_moves(target: Target, bounds: RECT) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(0, &mut info) }.is_err() || !info.flags.contains(GUI_INMOVESIZE) {
        return false;
    }
    match target {
        Target::Window(raw) => info.hwndMoveSize == HWND(raw as _),
        Target::Monitor(_) => {
            let mut at = RECT::default();
            unsafe { GetWindowRect(info.hwndMoveSize, &mut at) }.is_ok()
                && at.left < bounds.right
                && at.right > bounds.left
                && at.top < bounds.bottom
                && at.bottom > bounds.top
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_dragged_window_is_shown_as_it_is() {
        let start = Instant::now();
        let mut aside = Aside::new(start);
        for ms in (0..1000).step_by(20) {
            aside.made(at(start, ms));
            assert!(!aside.now(at(start, ms)));
        }
        aside.moving(at(start, 1000));
        aside.made(at(start, 1000));
        assert!(aside.now(at(start, 1000)) && aside.now(at(start, 1200)));
        aside.made(at(start, 1250));
        assert!(!aside.now(at(start, 1250)));
    }

    #[test]
    fn a_still_picture_stays_and_only_a_long_native_stream_is_left_to_the_original() {
        let start = Instant::now();
        let mut aside = Aside::new(start);
        assert!(!aside.now(at(start, 60_000)), "nothing moves");
        for ms in (60_000..69_990).step_by(10) {
            aside.native(at(start, ms));
            assert!(!aside.now(at(start, ms)));
        }
        aside.native(at(start, 70_000));
        assert!(aside.now(at(start, 70_000)));
        for ms in (70_010..70_050).step_by(10) {
            aside.made(at(start, ms));
            assert!(aside.now(at(start, ms)), "a few are not enough");
        }
        aside.made(at(start, 70_050));
        assert!(!aside.now(at(start, 70_050)));
    }

    #[test]
    fn a_pause_starts_the_wait_over() {
        let start = Instant::now();
        let mut aside = Aside::new(start);
        for ms in (0..9000).chain(10_000..19_000).step_by(100) {
            aside.native(at(start, ms));
            assert!(!aside.now(at(start, ms)));
        }
    }

    #[test]
    fn the_picture_fades_except_under_a_dragged_window() {
        let start = Instant::now();
        let mut aside = Aside::new(start);
        assert_eq!(aside.alpha(false, at(start, 5)), 255);
        let half = aside.alpha(true, at(start, 65));
        assert!((120..=135).contains(&half), "{half}");
        assert_eq!(aside.alpha(true, at(start, 200)), 0);
        assert!((120..=135).contains(&aside.alpha(false, at(start, 260))));
        assert_eq!(aside.alpha(false, at(start, 400)), 255);
        aside.moving(at(start, 401));
        assert_eq!(aside.alpha(true, at(start, 402)), 0);
    }

    #[test]
    fn it_leaves_at_once_and_comes_back_with_steady_frames() {
        let start = Instant::now();
        let mut aside = Aside::new(start);
        assert_eq!(aside.alpha(false, start), 255);
        aside.leave();
        assert!(aside.now(at(start, 8)));
        assert_eq!(aside.alpha(true, at(start, 8)), 0);
        for frame in 1..BACK_FRAMES as u64 {
            aside.made(at(start, 8 * frame));
            assert!(aside.now(at(start, 8 * frame)));
        }
        aside.made(at(start, 50));
        assert!(!aside.now(at(start, 50)));
        assert_eq!(aside.alpha(false, at(start, 300)), 255);
    }
}
