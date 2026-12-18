use std::{
    cell::RefCell,
    collections::HashSet,
    time::{Duration, Instant},
};

use gpui::{App, ElementId, Entity, Window, WindowId};

pub(crate) const DURATION: Duration = Duration::from_millis(160);
const STEP: Duration = Duration::from_micros(16_667);

pub(crate) fn appear(key: ElementId, window: &mut Window, cx: &mut App) -> f32 {
    let since = window.use_keyed_state(key, cx, |_, _| Instant::now());
    let progress = (since.read(cx).elapsed().as_secs_f32() / DURATION.as_secs_f32()).min(1.);
    if progress < 1. {
        next_frame(window, cx);
    }
    1. - (1. - progress).powi(5)
}

pub(crate) fn pulse(
    key: ElementId,
    period: Duration,
    (low, high): (f32, f32),
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let since = window.use_keyed_state(key, cx, |_, _| Instant::now());
    let phase = since.read(cx).elapsed().as_secs_f32() / period.as_secs_f32();
    next_frame(window, cx);
    low + (high - low) * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos())
}

struct Tween {
    from: f32,
    to: f32,
    since: Instant,
}

pub(crate) fn eased_by(key: &str, target: f32, window: &mut Window, cx: &mut App) -> f32 {
    thread_local! {
        static TWEENS: RefCell<std::collections::HashMap<String, Tween>> = RefCell::default();
    }
    let now = Instant::now();
    let (value, moving) = TWEENS.with(|tweens| {
        let mut tweens = tweens.borrow_mut();
        let tween = tweens.entry(key.to_owned()).or_insert(Tween {
            from: target,
            to: target,
            since: now,
        });
        let value = tween.value(now);
        if (tween.to - target).abs() > f32::EPSILON {
            *tween = Tween {
                from: value,
                to: target,
                since: now,
            };
            (value, true)
        } else {
            (value, tween.moving(now))
        }
    });
    if moving {
        next_frame(window, cx);
    }
    value
}

impl Tween {
    fn progress(&self, now: Instant) -> f32 {
        ((now - self.since).as_secs_f32() / DURATION.as_secs_f32()).clamp(0., 1.)
    }

    fn value(&self, now: Instant) -> f32 {
        let eased = 1. - (1. - self.progress(now)).powi(3);
        self.from + (self.to - self.from) * eased
    }

    fn moving(&self, now: Instant) -> bool {
        self.progress(now) < 1.
    }
}

pub(crate) fn eased(key: ElementId, target: f32, window: &mut Window, cx: &mut App) -> f32 {
    let tween = window.use_keyed_state(key, cx, |_, _| Tween {
        from: target,
        to: target,
        since: Instant::now(),
    });
    let now = Instant::now();
    let (value, moving, to) = {
        let tween = tween.read(cx);
        let progress = ((now - tween.since).as_secs_f32() / DURATION.as_secs_f32()).clamp(0., 1.);
        let eased = 1. - (1. - progress).powi(3);
        (
            tween.from + (tween.to - tween.from) * eased,
            progress < 1.,
            tween.to,
        )
    };
    if (to - target).abs() > f32::EPSILON {
        tween.update(cx, |tween, _| {
            *tween = Tween {
                from: value,
                to: target,
                since: now,
            }
        });
        next_frame(window, cx);
    } else if moving {
        next_frame(window, cx);
    }
    value
}

fn next_frame(window: &mut Window, cx: &mut App) {
    thread_local! {
        static PENDING: RefCell<HashSet<WindowId>> = RefCell::default();
    }
    let id = window.window_handle().window_id();
    if !PENDING.with(|pending| pending.borrow_mut().insert(id)) {
        return;
    }
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(STEP).await;
            PENDING.with(|pending| pending.borrow_mut().remove(&id));
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
}

pub(crate) fn hover(key: ElementId, window: &mut Window, cx: &mut App) -> Entity<bool> {
    window.use_keyed_state(key, cx, |_, _| false)
}

pub(crate) fn report(state: &Entity<bool>) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let state = state.clone();
    move |hovered, _, cx| {
        state.update(cx, |value, cx| {
            if *value != *hovered {
                *value = *hovered;
                cx.notify();
            }
        })
    }
}
