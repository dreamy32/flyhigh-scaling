use super::*;

const VIDEO: GridRect = rect(2, 3, 22, 14);
const PERSON: GridRect = rect(9, 5, 16, 14);
const REEL: GridRect = rect(9, 0, 21, 18);
const FILM: f64 = 1000.0 / 24.0;
/// A recorded one: the pixels that moved were 217..1689 and 137..965.
const PART: Part = Part {
    left: 216,
    top: 136,
    right: 1690,
    bottom: 966,
    of: (1920, 1080),
};

const fn rect(left: usize, top: usize, right: usize, bottom: usize) -> GridRect {
    GridRect {
        left,
        top,
        right,
        bottom,
    }
}

/// A window on a display: `page` names the areas that change at a refresh besides the video's own frames.
struct Page {
    refresh: u32,
    video: Option<(GridRect, f64)>,
    /// The video in pixels, where Windows tells what is painted.
    part: Option<Part>,
    tracked: VideoArea,
    next: f64,
    now: f64,
    frames: Vec<f64>,
    views: Vec<(f64, View)>,
}

impl Page {
    fn new(refresh: u32, video: Option<(GridRect, f64)>) -> Self {
        let mut tracked = VideoArea::default();
        tracked.set_window(false, refresh);
        Self {
            refresh,
            video,
            part: None,
            tracked,
            next: 0.0,
            now: 0.0,
            frames: Vec::new(),
            views: Vec::new(),
        }
    }

    fn run(&mut self, ms: f64, mut page: impl FnMut(f64) -> Vec<GridRect>) {
        let end = self.now + ms;
        while self.now < end {
            self.now += 1000.0 / f64::from(self.refresh);
            let mut changed = NOTHING;
            // one rectangle around all that a browser paints at once
            let mut painted: Option<Part> = None;
            let mut paint = |part: Part| {
                painted = Some(painted.map_or(part, |all| all.around(part)));
            };
            let mut change = |rect: GridRect| {
                for (row, cells) in changed.iter_mut().zip(mask(rect)) {
                    *row |= cells;
                }
            };
            for rect in page(self.now) {
                change(rect);
                if let Some(Part { of, .. }) = self.part {
                    let (left, top, right, bottom) = Part::from(rect).pixels(of);
                    paint(Part {
                        left,
                        top,
                        right,
                        bottom,
                        of,
                    });
                }
            }
            if let Some((area, interval)) = self.video
                && self.now >= self.next
            {
                self.next = self.next.max(self.now - interval) + interval;
                change(area);
                self.part.into_iter().for_each(&mut paint);
            }
            self.tracked.paints(painted.into_iter().collect());
            if changed != NOTHING && self.tracked.capture(self.now, &changed) == Capture::Frame {
                self.frames.push(self.now);
            }
            let view = self.tracked.view(self.now);
            if self.views.last().is_none_or(|(_, last)| *last != view) {
                self.views.push((self.now, view));
            }
        }
    }

    fn still(&mut self, ms: f64) {
        self.run(ms, |_| vec![]);
    }

    fn view(&self) -> View {
        self.views.last().unwrap().1
    }

    fn area(&self) -> Option<GridRect> {
        self.tracked.video.as_ref().map(|video| video.area)
    }

    fn gaps(&self, from: f64) -> Vec<f64> {
        let at: Vec<_> = self.frames.iter().filter(|&&at| at > from).collect();
        at.windows(2).map(|pair| pair[1] - pair[0]).collect()
    }
}

fn playing() -> Page {
    let mut page = Page::new(120, Some((VIDEO, FILM)));
    page.still(1500.0);
    page
}

fn random() -> impl FnMut() -> f64 {
    let mut seed = 5u64;
    move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / (1_u64 << 31) as f64
    }
}

/// Whether a page that scrolls moves at a refresh. Of 89 recorded ones the sparsest moved at 44 % of the refreshes, one
/// in ten at less than 80 %, half of them at all.
fn scrolling() -> impl FnMut(f64) -> bool {
    scrolls_at(0.5)
}

fn scrolls_at(share: f64) -> impl FnMut(f64) -> bool {
    let mut random = random();
    move |now| random() < share + 0.13 * (now / 900.0).sin()
}

/// A minute of shots, some calm: a person moves, and now and then the rest of the picture is drawn anew.
fn shots(page: &mut Page, whole: GridRect, interval: f64) {
    for shot in 0..12 {
        let calm = shot % 2 == 1;
        page.video = Some((if calm { PERSON } else { whole }, interval));
        let (mut next, mut frame) = (page.next, 0);
        page.run(5000.0, |now| {
            if now >= next {
                next = next.max(now - interval) + interval;
                frame += 1;
                if calm && frame % 4 == 0 {
                    return vec![whole];
                }
            }
            vec![]
        });
    }
}

#[test]
fn a_page_without_a_video_is_left_alone() {
    let mut page = Page::new(120, None);
    // typing, hovering, a caret that blinks, a page that jumps
    page.run(10_000.0, |now| match now as u64 % 1700 {
        t if t % 170 < 9 => vec![rect(4, 5, 9, 6)],
        900..909 | 1300..1309 => vec![rect(1, 1, 30, 17)],
        _ => vec![],
    });
    assert_eq!(page.views.len(), 1, "{:?}", page.views);
    assert!(page.view().hidden);
    assert!(page.frames.is_empty(), "nothing to generate for");
}

#[test]
fn a_video_is_found_within_a_few_frames() {
    for (interval, within) in [
        (FILM, 230.0),
        (1000.0 / 30.0, 190.0),
        (1000.0 / 60.0, 320.0),
    ] {
        let mut page = Page::new(144, Some((VIDEO, interval)));
        page.still(1000.0);
        let (at, view) = page.views[1];
        assert!(at <= within, "{at} ms at {interval}");
        assert_eq!(
            view.area,
            Some(VIDEO.into()),
            "its frames fill it: the edges are sure"
        );
        assert_eq!(page.views.len(), 2, "{:?}", page.views);
    }
}

#[test]
fn a_fast_video_needs_room_on_the_display() {
    let mut page = Page::new(75, Some((VIDEO, 1000.0 / 60.0)));
    page.still(4000.0);
    assert!(page.view().hidden);
}

#[test]
fn from_reel_to_reel_the_output_is_gone_for_the_swipe_only() {
    for (share, most) in [(0.5, 250.0), (0.85, 100.0)] {
        reels(share, most);
    }
}

fn reels(share: f64, most: f64) {
    let mut random = random();
    let mut page = Page::new(144, Some((REEL, 1000.0 / 30.0)));
    page.still(3000.0);
    let mut moves = scrolls_at(share);
    let mut away = Vec::new();
    for reel in 0..20 {
        let views = page.views.len();
        assert!(!page.view().hidden, "reel {reel}");
        let swipe = 250.0 + 300.0 * random();
        let from = page.now;
        page.run(swipe, |now| {
            if moves(now) {
                vec![rect(1, 0, 31, 18)]
            } else {
                vec![]
            }
        });
        page.video = Some((
            REEL,
            [1000.0 / 30.0, 1000.0 / 60.0, FILM, 1000.0 / 25.0][reel % 4],
        ));
        page.next = page.now + 40.0 * random();
        let swiped = page.now;
        page.still(4000.0 + 3000.0 * random());
        let changes = &page.views[views..];
        assert_eq!(changes.len(), 2, "reel {reel}: {changes:?}");
        assert!(
            changes[0].0 - from <= most,
            "left after {}",
            changes[0].0 - from
        );
        away.push(changes[1].0 - swiped);
    }
    let longest = away.iter().copied().fold(0.0, f64::max);
    // 60 fps takes the longest: a page can scroll as fast
    assert!(longest <= 350.0, "{away:?}");
    away.sort_by(f64::total_cmp);
    assert!(away[10] <= 200.0, "{away:?}");
}

#[test]
fn only_what_the_video_does_sets_its_pace() {
    let mut page = playing();
    let from = page.now;
    // a chat and an animated advert on every refresh, a hover effect
    page.run(5000.0, |now| {
        let mut moving = vec![rect(26, 2, 32, 17), rect(0, 0, 6, 1)];
        if now as u64 % 700 < 300 {
            moving.push(rect(4, 15, 8, 16));
        }
        moving
    });
    let gaps = page.gaps(from);
    assert!(gaps.len() >= 117, "{} of 120 frames", gaps.len());
    assert!(gaps.iter().all(|gap| (gap - FILM).abs() < 9.0), "{gaps:?}");
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    assert_eq!(page.area(), Some(VIDEO));
}

#[test]
fn the_players_own_buttons_do_not_touch_its_pace() {
    let mut page = playing();
    // the first of them can pass for a frame of a calm shot
    let from = page.now + 2.0 * FILM;
    page.run(4100.0, |_| vec![rect(2, 12, 22, 14)]);
    let gaps = page.gaps(from);
    assert!(gaps.len() >= 93, "{} of 96 frames", gaps.len());
    assert!(gaps.iter().all(|gap| (gap - FILM).abs() < 9.0), "{gaps:?}");
}

/// The glow a player draws around the video, over the cells at its edge too.
fn glow(video: GridRect) -> Vec<GridRect> {
    let (left, right) = (video.left.saturating_sub(1), (video.right + 3).min(COLS));
    let (top, bottom) = (video.top - 1, (video.bottom + 2).min(ROWS));
    vec![
        rect(left, top, right, video.top + 1),
        rect(left, video.bottom - 1, right, bottom),
        rect(left, top, video.left + 1, bottom),
        rect(video.right - 1, top, video.right, bottom),
    ]
}

#[test]
fn a_glow_around_the_video_is_no_frame_of_it() {
    // as recorded: with every other frame, a refresh or so off
    for refresh in [60, 120, 144] {
        for area in [VIDEO, rect(0, 2, 23, 16)] {
            for off in [-2, -1, 0, 1, 3] {
                let interval = 1000.0 / 30.0;
                let mut page = Page::new(refresh, Some((area, interval)));
                let mut next = 1000.0 + f64::from(off) * 1000.0 / f64::from(refresh);
                page.run(40_000.0, |now| {
                    if now < next {
                        return vec![];
                    }
                    next += 2.0 * interval;
                    glow(area)
                });
                assert_eq!(page.views.len(), 2, "{refresh} Hz, {off}: {:?}", page.views);
                assert_eq!(page.area(), Some(area), "{refresh} Hz, {off}");
                let gaps = page.gaps(2000.0);
                let late = 1000.0 / f64::from(refresh) + 1.0;
                assert!(
                    gaps.iter().all(|&gap| (gap - interval).abs() <= late),
                    "{refresh} Hz, {off}: {gaps:?}"
                );
            }
        }
    }
}

#[test]
fn the_largest_of_two_videos_sets_the_pace() {
    let second = rect(3, 15, 21, 18);
    let mut page = Page::new(120, Some((VIDEO, FILM)));
    let mut every = false;
    page.run(6000.0, |_| {
        every = !every;
        if every { vec![second] } else { vec![] }
    });
    assert_eq!(page.area(), Some(VIDEO), "{:?}", page.views);
    let gaps = page.gaps(3000.0);
    assert!(gaps.iter().all(|gap| (gap - FILM).abs() < 9.0), "{gaps:?}");
}

#[test]
fn a_calm_shot_does_not_lose_the_video() {
    let mut page = playing();
    let from = page.now;
    shots(&mut page, VIDEO, FILM);
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    let gaps = page.gaps(from);
    let long = gaps.iter().filter(|&&gap| gap > 1.5 * FILM).count();
    assert!(
        gaps.len() >= 1430 && long == 0,
        "{} frames, {long} long",
        gaps.len()
    );
}

#[test]
fn a_fullscreen_window_is_the_video_from_a_calm_shot_on() {
    let interval = 1000.0 / 30.0;
    let mut page = Page::new(144, Some((PERSON, interval)));
    page.tracked.set_window(true, 144);
    page.still(500.0);
    assert_eq!(page.view(), View::default());
    let from = page.now;
    shots(&mut page, WINDOW, interval);
    page.run(3000.0, |_| vec![rect(0, 15, 32, 18)]);
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    let gaps = page.gaps(from);
    let long = gaps.iter().filter(|&&gap| gap > 1.5 * interval).count();
    assert!(
        gaps.len() >= 1870 && long == 0,
        "{} frames, {long} long",
        gaps.len()
    );
    page.tracked.set_window(false, 144);
    assert!(
        page.tracked.view(page.now).hidden,
        "the page is laid out anew"
    );
}

#[test]
fn a_part_that_was_missed_joins_the_video() {
    let mut page = Page::new(120, Some((PERSON, FILM)));
    page.still(1500.0);
    assert_eq!(page.area(), Some(PERSON));
    page.video = Some((VIDEO, FILM));
    page.still(1500.0);
    assert_eq!(page.area(), Some(VIDEO));
    assert!(!page.views[1..].iter().any(|(_, view)| view.hidden));
}

#[test]
fn a_video_that_became_smaller_is_covered_alone_after_a_while() {
    let mut page = playing();
    page.video = Some((PERSON, FILM));
    page.still(10_000.0);
    assert_eq!(page.area(), Some(VIDEO), "a calm shot");
    page.still(15_000.0);
    assert_eq!(page.area(), Some(PERSON));
}

#[test]
fn a_stopped_video_shows_the_page_and_comes_back_at_once() {
    let mut page = playing();
    page.video = None;
    page.still(600.0);
    assert!(page.view().hidden);
    page.run(3000.0, |_| vec![rect(2, 12, 22, 14)]);
    assert!(page.view().hidden, "its buttons are not the video");
    page.still(1000.0);
    assert!(page.tracked.started());
    page.video = Some((VIDEO, FILM));
    page.next = page.now;
    page.still(250.0);
    assert!(!page.view().hidden);
    assert!(
        page.tracked.started(),
        "the pause is no interval of the video's"
    );
    assert!(!page.tracked.started());
}

#[test]
fn a_page_that_scrolls_is_no_video() {
    for seconds in [0.3, 1.0, 10.0] {
        let mut page = Page::new(144, None);
        let mut moves = scrolling();
        for _ in 0..(30.0 / seconds) as usize {
            page.run(1000.0 * seconds, |now| {
                if moves(now) {
                    vec![rect(1, 0, 24, 18)]
                } else {
                    vec![]
                }
            });
            page.still(400.0);
        }
        // the output comes some 40 ms later and holds the picture that is there: what is this short is not seen
        let mut shown = 0;
        for pair in page.views.windows(2).filter(|pair| !pair[0].1.hidden) {
            assert!(pair[1].0 - pair[0].0 < 70.0, "{seconds}: {:?}", page.views);
            shown += 1;
        }
        assert!(shown <= 4 && page.view().hidden, "{seconds}: {shown}");
    }
}

/// A 60 fps video, as streams and games are recorded: 30 fps in it, and after two seconds this share of the frames
/// between is new too. Three of a hundred come a refresh late.
fn uneven(share: f64) -> impl FnMut(f64) -> bool {
    let mut random = random();
    let (mut slot, mut late) = (0, false);
    move |now| {
        let next = (now * 60.0 / 1000.0) as u64;
        let share = if now < 2000.0 { 0.0 } else { share };
        let new = next > slot && (next.is_multiple_of(2) || random() < share);
        slot = next;
        if new && random() < 0.03 {
            late = true;
            return false;
        }
        std::mem::take(&mut late) || new
    }
}

#[test]
fn a_video_of_an_uneven_rate_is_no_page_that_scrolls() {
    const THEATRE: GridRect = rect(0, 0, 26, 18);
    for refresh in [60, 75, 100, 120, 144, 165, 240] {
        for area in [VIDEO, THEATRE, WINDOW] {
            for share in [0.0, 0.1, 0.3, 0.5, 0.7, 0.9, 1.0] {
                let mut page = Page::new(refresh, None);
                let mut new = uneven(share);
                page.run(60_000.0, |now| if new(now) { vec![area] } else { vec![] });
                // below 114 Hz one of 60 fps has nothing to gain: it is a video for the moments it has 30
                let most = if refresh >= 120 { 6 } else { 65 };
                let changes = page.views.len();
                assert!(
                    changes <= most,
                    "{refresh} Hz, {area:?}, {share}: {changes}"
                );
                assert!(refresh < 120 || !page.view().hidden);
            }
        }
    }
}

#[test]
fn a_video_that_scrolls_away_is_left_within_a_few_frames() {
    for (video, page_moves) in [(VIDEO, rect(0, 1, 32, 18)), (REEL, rect(1, 0, 32, 18))] {
        let mut page = Page::new(144, Some((video, 1000.0 / 30.0)));
        page.still(2000.0);
        let from = page.now;
        let mut moves = scrolling();
        page.run(
            400.0,
            |now| if moves(now) { vec![page_moves] } else { vec![] },
        );
        let (at, view) = page.views[2];
        assert!(view.hidden && at - from <= 100.0, "{} ms", at - from);
    }
}

#[test]
fn comments_that_scroll_beside_the_video_do_not_join_it() {
    let mut page = Page::new(144, Some((REEL, 1000.0 / 30.0)));
    page.still(2000.0);
    let from = page.now;
    let mut moves = scrolling();
    page.run(6000.0, |now| {
        if moves(now) {
            vec![rect(21, 0, 31, 18)]
        } else {
            vec![]
        }
    });
    assert_eq!(page.area(), Some(REEL));
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    let gaps = page.gaps(from);
    assert!(
        gaps.len() >= 175 && gaps.iter().all(|&gap| gap < 50.0),
        "{gaps:?}"
    );
}

#[test]
fn a_dropped_frame_does_not_stop_the_video() {
    let mut page = playing();
    for _ in 0..20 {
        page.still(700.0);
        page.next += FILM;
    }
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
}

#[test]
fn the_largest_part_that_holds_together() {
    let mut cells = mask(rect(1, 1, 4, 4));
    for (row, more) in cells.iter_mut().zip(mask(rect(6, 2, 12, 9))) {
        *row |= more;
    }
    let (area, part) = largest(&cells).unwrap();
    assert_eq!((area, part), (rect(6, 2, 12, 9), mask(rect(6, 2, 12, 9))));
    assert_eq!(largest(&NOTHING), None);
    assert_eq!(largest(&mask(WINDOW)).unwrap().0, WINDOW);
}

#[test]
fn pixels_round_outwards() {
    let pixels = |cells, size| Part::from(cells).pixels(size);
    assert_eq!(pixels(WINDOW, (2560, 1440)), (0, 0, 2560, 1440));
    assert_eq!(pixels(rect(1, 1, 3, 2), (1000, 500)), (31, 27, 94, 56));
    // a window's own pixels stay what they are, at a render scale of 100 %
    assert_eq!(PART.pixels(PART.of), (216, 136, 1690, 966));
    assert_eq!(PART.pixels((960, 540)), (108, 68, 845, 483));
}

#[test]
fn a_small_video_on_a_page_of_its_own_is_not_the_last_ones_place() {
    let mut page = Page::new(144, Some((rect(2, 1, 30, 18), FILM)));
    page.still(3000.0);
    // another page opens: all of it is drawn anew, with a small video on it
    let small = rect(4, 5, 19, 14);
    page.video = Some((small, FILM));
    let from = page.now;
    page.run(6000.0, |now| {
        if now - from < 20.0 {
            vec![WINDOW]
        } else {
            vec![]
        }
    });
    assert_eq!(page.view().area, Some(small.into()), "{:?}", page.views);
}

#[test]
fn a_window_that_leaves_fullscreen_has_the_video_somewhere_else() {
    let mut page = playing();
    page.tracked.set_window(true, 120);
    page.still(3000.0);
    page.tracked.set_window(false, 120);
    let small = rect(4, 5, 19, 14);
    page.video = Some((small, FILM));
    page.still(3000.0);
    assert_eq!(page.view().area, Some(small.into()), "{:?}", page.views);
}

#[test]
fn buttons_that_fade_over_the_video_do_not_end_it() {
    let mut page = playing();
    let views = page.views.len();
    let frames = page.now;
    for _ in 0..6 {
        let from = page.now;
        page.run(1500.0, |now| {
            if now - from < 250.0 {
                vec![rect(VIDEO.left, 8, VIDEO.right, VIDEO.bottom)]
            } else {
                vec![]
            }
        });
    }
    assert_eq!(page.views.len(), views, "{:?}", page.views);
    // and they are no frames of it: one may come early as they end
    let gaps = page.gaps(frames);
    let early = gaps.iter().filter(|&&gap| gap < 0.7 * FILM);
    assert!(early.count() <= 6, "{gaps:?}");
}

fn painted_page() -> Page {
    let mut page = Page::new(144, Some((PART.cells(), 1000.0 / 30.0)));
    page.part = Some(PART);
    page
}

#[test]
fn the_video_is_covered_to_the_pixel_where_windows_tells_what_is_painted() {
    let mut page = painted_page();
    page.still(3000.0);
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    assert_eq!(page.view().area, Some(PART));
    // a calm shot paints all of it too
    page.video = Some((rect(12, 6, 17, 12), 1000.0 / 30.0));
    page.still(30_000.0);
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
}

#[test]
fn what_is_painted_with_the_video_does_not_join_it() {
    // a glow around it with every other frame, as recorded
    let mut page = painted_page();
    let mut frame = 0;
    page.run(10_000.0, |now| {
        let due = (now / (1000.0 / 15.0)) as u32;
        let new = std::mem::replace(&mut frame, due) != due;
        if new {
            vec![rect(0, 2, 32, 17)]
        } else {
            vec![]
        }
    });
    assert_eq!(page.view().area, Some(PART), "{:?}", page.views);
    // comments that scroll next to it for seconds
    let mut page = painted_page();
    page.still(3000.0);
    let views = page.views.len();
    let mut moves = scrolling();
    page.run(5000.0, |now| {
        if moves(now) {
            vec![rect(29, 2, 32, 17)]
        } else {
            vec![]
        }
    });
    let wrong = page.views[views..]
        .iter()
        .find(|(_, view)| view.area.is_some_and(|area| area != PART));
    assert!(wrong.is_none(), "{wrong:?}");
}

#[test]
fn a_video_that_changes_its_size_is_followed_at_once() {
    let mut page = painted_page();
    page.still(3000.0);
    for part in [
        // the theatre mode, the small player in the corner, and back
        Part {
            left: 0,
            top: 80,
            right: 1906,
            bottom: 900,
            ..PART
        },
        Part {
            left: 1200,
            top: 600,
            right: 1880,
            bottom: 984,
            ..PART
        },
        PART,
    ] {
        page.part = Some(part);
        page.video = Some((part.cells(), 1000.0 / 30.0));
        let from = page.now;
        page.still(2000.0);
        assert_eq!(page.view().area, Some(part), "{:?}", page.views);
        let (at, _) = page.views.last().unwrap();
        assert!(at - from < 700.0, "{} ms", at - from);
    }
}

#[test]
fn a_browser_that_paints_all_of_its_window_leaves_the_cells() {
    let mut page = Page::new(144, Some((VIDEO, FILM)));
    page.part = Some(Part {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
        ..PART
    });
    page.still(3000.0);
    assert_eq!(page.view().area, Some(VIDEO.into()));
}

#[test]
fn the_buttons_of_an_upright_videos_player_do_not_widen_it() {
    // recorded: a reel with black bars on both sides, and what is painted while its buttons are shown
    let reel = Part {
        left: 772,
        top: 384,
        right: 1134,
        bottom: 1025,
        of: (1920, 1080),
    };
    let player = Part {
        left: 578,
        right: 1328,
        bottom: 1026,
        ..reel
    };
    let mut page = Page::new(144, Some((reel.cells(), 1000.0 / 30.0)));
    page.part = Some(reel);
    page.still(2000.0);
    let hover = |page: &mut Page, ms: f64| {
        page.part = Some(player);
        // the bar of the time, at every refresh
        page.run(ms, |_| vec![rect(12, 16, 19, 17)]);
        page.part = Some(reel);
    };
    for ms in [400.0, 3000.0] {
        hover(&mut page, ms);
        page.still(1500.0);
    }
    assert_eq!(page.views.len(), 2, "{:?}", page.views);
    // it is paused, and its buttons are there as it plays on
    page.video = None;
    page.still(3000.0);
    assert!(page.view().hidden);
    page.video = Some((reel.cells(), 1000.0 / 30.0));
    hover(&mut page, 2000.0);
    page.still(1000.0);
    assert_eq!(page.views.len(), 4, "{:?}", page.views);
    assert_eq!(page.view().area, Some(reel));
}

/// A film of 24 fps on 120 Hz as a browser shows it, with a glow around it: how many refreshes from one frame to the
/// next, from a recording. Little moves in it, and the glow is painted alone or with a frame.
const SHOWN_AFTER: [u32; 16] = [5, 5, 5, 6, 4, 7, 4, 5, 5, 3, 7, 5, 4, 6, 5, 4];
const FILM_PART: Part = Part {
    left: 269,
    top: 170,
    right: 2274,
    bottom: 1298,
    of: (2560, 1440),
};
const WITH_GLOW: Part = Part {
    left: 0,
    top: 170,
    right: 2542,
    bottom: 1299,
    of: (2560, 1440),
};

/// Runs it for some seconds, its new pictures `slower` times as far apart: how many there were, how many were counted,
/// how many other captures were, and what the output covered.
fn film_with_glow(slower: u32, buttons: impl Fn(u32) -> bool) -> (usize, usize, usize, Vec<View>) {
    let refresh = 1000.0 / 120.0;
    let mut tracked = VideoArea::default();
    tracked.set_window(false, 120);
    let glow = both(
        &mask(WITH_GLOW.cells()),
        &std::array::from_fn(|_| !columns(rect(4, 0, 28, 18))),
    );
    let (mut due, mut nth) = (0, 0);
    let (mut frames, mut counted, mut others, mut views) = (0, 0, 0, Vec::new());
    for tick in 0..120 * 12 {
        let now = f64::from(tick) * refresh;
        let view = tracked.view(now);
        if views.last() != Some(&view) {
            views.push(view);
        }
        let film = tick == due;
        // all of it at first, then a calm shot: a bit of the picture at a time
        let place = 6 + nth % 3;
        let moves = if tick < 240 {
            FILM_PART.cells()
        } else {
            rect(place, 5, place + 7, 9)
        };
        let mut cells = if film { mask(moves) } else { NOTHING };
        if film {
            due += SHOWN_AFTER[nth % SHOWN_AFTER.len()] * slower;
            nth += 1;
        }
        let glows = tick % 10 == 3;
        if glows {
            cells = std::array::from_fn(|row| cells[row] | glow[row]);
        }
        let hovers = tick > 600 && buttons(tick);
        if hovers {
            cells[14] |= 1 << (8 + tick / 60);
        }
        if cells == NOTHING {
            continue;
        }
        tracked.paints(vec![if glows || hovers {
            WITH_GLOW
        } else {
            FILM_PART
        }]);
        let capture = tracked.capture(now, &cells);
        if tick > 360 {
            frames += usize::from(film);
            counted += usize::from(film && capture == Capture::Frame);
            others += usize::from(!film && capture == Capture::Frame);
        }
    }
    (frames, counted, others, views)
}

#[test]
fn all_frames_of_a_calm_film_count_however_unevenly_they_are_shown() {
    let (frames, counted, others, views) = film_with_glow(1, |_| false);
    assert!(frames > 180, "{frames}");
    assert!(counted * 100 >= frames * 97, "{counted} of {frames}");
    assert!(others * 100 <= frames * 3, "{others} others");
    // the glow is no part of it, and it is never taken for one again
    assert_eq!(views.last().unwrap().area, Some(FILM_PART));
    assert!(views.len() <= 3, "{views:?}");
}

#[test]
fn buttons_that_move_over_a_film_are_none_of_its_frames() {
    let (frames, counted, others, views) = film_with_glow(1, |tick| tick % 2 == 0);
    assert!(counted * 100 >= frames * 90, "{counted} of {frames}");
    assert!(others * 100 <= frames * 10, "{others} others of {frames}");
    assert_eq!(views.last().unwrap().area, Some(FILM_PART));
    assert!(views.len() <= 3, "{views:?}");
}

#[test]
fn a_film_with_few_new_pictures_is_not_dropped() {
    // 8 a second
    let (_, _, _, views) = film_with_glow(3, |_| false);
    let shown = views.iter().position(|view| !view.hidden);
    let dropped = shown.is_some_and(|from| views[from..].iter().any(|view| view.hidden));
    assert!(!dropped, "{views:?}");
}
