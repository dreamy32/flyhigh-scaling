use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::Result;

use crate::{
    framegen::{Pacer, PacerOptions, Request, SourceFrame, Tick},
    half_rate::HalfRate,
    recording::{Moment, Recorder},
    session::Picture,
};

const HELD_FRAME: u32 = 2;
const KEEP_AGE: Duration = Duration::from_millis(400);

const SLOW_MS: std::ops::Range<f64> = 18.5..20.5;
const SLOW_SPREAD: f64 = 0.5;

type Place = (u32, f32);

struct Kept {
    id: u32,
    place: Place,
    picture: Picture,
}

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(|| Instant::now() - Duration::from_secs(1))
}

pub(crate) fn host_ms(time: Instant) -> f64 {
    let epoch = epoch();
    if time >= epoch {
        time.duration_since(epoch).as_secs_f64() * 1000.0
    } else {
        -(epoch.duration_since(time).as_secs_f64() * 1000.0)
    }
}

pub(crate) struct Playback {
    pacer: Pacer,
    options: PacerOptions,
    half_rate: HalfRate,
    pub(crate) x2_held: bool,
    slow: bool,
    spread_auto: bool,
    pair_ms: f64,
    mid_ms: f64,
    sources: VecDeque<Kept>,
    outputs: VecDeque<Kept>,
    pending: Vec<Request>,
    answered: Vec<u64>,
    dismissed: VecDeque<u64>,
    next_id: u32,
    pushed: VecDeque<u32>,
    announced: Option<u32>,
    lookahead: bool,
    pair: (Option<u32>, Option<u32>),
    pub(crate) last: Tick,
    pub(crate) anchor: Option<Instant>,
    pub(crate) missing: u64,
    keep: usize,
    pub(crate) recorder: Option<Arc<Recorder>>,
}

/// Pictures held per side: what the pacer queue can still ask for,
/// plus the ones around it. Holding more only pins output textures
/// the pool could be reusing.
fn kept_for(queue: u32) -> usize {
    queue as usize + 4
}

impl Playback {
    pub(crate) fn new(pacer: Pacer, lookahead: bool, spread_auto: bool) -> Self {
        let options = pacer.options();
        Self {
            keep: kept_for(options.queue_capacity),
            pacer,
            options,
            half_rate: HalfRate::default(),
            x2_held: false,
            slow: false,
            spread_auto,
            pair_ms: 0.0,
            mid_ms: 0.0,
            pushed: VecDeque::new(),
            announced: None,
            lookahead,
            sources: VecDeque::new(),
            outputs: VecDeque::new(),
            pending: Vec::new(),
            answered: Vec::new(),
            dismissed: VecDeque::new(),
            next_id: 1,
            pair: (None, None),
            last: Tick::default(),
            anchor: None,
            missing: 0,
            recorder: None,
        }
    }

    pub(crate) fn pacer_options(&self) -> PacerOptions {
        self.options
    }

    pub(crate) fn set_pacer_options(
        &mut self,
        now: Instant,
        options: &PacerOptions,
        spread_auto: bool,
    ) -> Result<()> {
        self.keep = kept_for(options.queue_capacity);
        self.options = *options;
        self.spread_auto = spread_auto;
        self.x2_held &= holds_x2(options);
        self.apply_options(now)
    }

    fn apply_options(&mut self, now: Instant) -> Result<()> {
        let mut options = self.options;
        if self.x2_held {
            options.limit_to_display = 0;
            options.max_factor = 2;
        }
        // The slow-source floor is an Auto-spread heuristic; an explicit
        // spread below it is the user's latency choice, not a mistake.
        if self.slow && self.spread_auto && options.low_latency == 1 {
            options.spread = options.spread.max(SLOW_SPREAD);
        }
        self.pacer.set_options(host_ms(now), &options)
    }

    fn follow_rate(&mut self, now: Instant, refresh_hz: u32) -> Result<()> {
        let work = self.pair_ms + self.mid_ms;
        let held = self
            .half_rate
            .frame(host_ms(now), f64::from(refresh_hz), work)
            && holds_x2(&self.options);
        let slow = self
            .half_rate
            .interval_ms()
            .is_some_and(|interval| is_slow(self.slow, interval));
        if held != self.x2_held || slow != self.slow {
            self.x2_held = held;
            self.slow = slow;
            self.apply_options(now)?;
        }
        Ok(())
    }

    fn id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        id
    }

    pub(crate) fn source(
        &mut self,
        now: Instant,
        picture: Picture,
        pts: Instant,
        kind: u32,
        motion: Option<f64>,
        skipped: u32,
        refresh_hz: u32,
    ) -> Result<(u32, Vec<Request>, bool)> {
        if kind != HELD_FRAME {
            self.follow_rate(now, refresh_hz)?;
        }
        let id = self.id();
        let frame = SourceFrame {
            id,
            pts_ms: host_ms(pts),
            kind,
            has_motion: u32::from(motion.is_some()),
            motion: motion.unwrap_or_default(),
            skipped,
        };
        self.announced = Some(id);
        self.sources.push_back(Kept {
            id,
            place: (id, 1.0),
            picture,
        });
        prune(&mut self.sources, now, self.keep);
        self.pacer.source_frame(host_ms(now), &frame)?;
        let wants_pair = self.pacer.wants_pair()?;
        let requests = self.pacer.requests()?;
        self.queue(requests);
        Ok((id, self.take(), wants_pair))
    }

    pub(crate) fn pushed(&mut self, id: u32) {
        self.pushed.push_back(id);
        if self.pushed.len() > 3 {
            self.pushed.pop_front();
        }
        let back = usize::from(self.lookahead);
        let at = |from_end: usize| {
            self.pushed
                .len()
                .checked_sub(from_end + back)
                .and_then(|index| self.pushed.get(index).copied())
        };
        self.pair = (at(2), at(1));
        self.answered.clear();
        let (pair, next) = (self.pair, self.next_pair());
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|request| {
                matches(request, pair) || next.is_some_and(|next| matches(request, next))
            });
        self.pending = keep;
        for request in gone {
            self.dismiss(&request);
        }
    }

    pub(crate) fn dismiss(&mut self, request: &Request) {
        if self.answered.contains(&request.id) || self.dismissed.contains(&request.id) {
            return;
        }
        self.dismissed.push_back(request.id);
        if self.dismissed.len() > 256 {
            self.dismissed.pop_front();
        }
        self.note_skipped(request);
        let _ = self.pacer.skipped(request.id);
    }

    fn note_skipped(&self, request: &Request) {
        if let Some(recorder) = &self.recorder {
            recorder.note(Moment::Skipped {
                id: request.current,
                t: request.t,
            });
        }
    }

    pub(crate) fn reset(&mut self, now: Instant) -> Result<()> {
        self.pair = (None, None);
        self.pushed.clear();
        self.announced = None;
        self.pending.clear();
        self.answered.clear();
        self.pacer.reset(host_ms(now))?;
        self.pacer.mode_change(host_ms(now))
    }

    pub(crate) fn deadline(&self, request: &Request) -> f64 {
        self.pacer.request_deadline(request.id)
    }

    pub(crate) fn pair_ready(&mut self, now: Instant) -> Result<()> {
        if self.pacer.pair_ready(host_ms(now))? > 0 {
            let requests = self.pacer.requests()?;
            self.queue(requests);
        }
        Ok(())
    }

    pub(crate) fn wanted(&self, request: &Request) -> bool {
        matches(request, self.pair) && !self.answered.contains(&request.id)
    }

    pub(crate) fn has_requests(&self) -> bool {
        self.pending
            .iter()
            .any(|request| matches(request, self.pair))
    }

    pub(crate) fn take(&mut self) -> Vec<Request> {
        let pair = self.pair;
        let (now, later) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|request| matches(request, pair));
        self.pending = later;
        now
    }

    fn next_pair(&self) -> Option<(Option<u32>, Option<u32>)> {
        if self.lookahead {
            return self
                .pair
                .1
                .is_some()
                .then(|| (self.pair.1, self.pushed.back().copied()));
        }
        let newest = self.pushed.back().copied();
        self.announced
            .filter(|&id| newest.is_some() && newest != Some(id))
            .map(|id| (newest, Some(id)))
    }

    fn queue(&mut self, requests: Vec<Request>) {
        let next = self.next_pair();
        for request in requests {
            let upcoming = next.is_some_and(|next| matches(&request, next));
            if self.wanted(&request) || upcoming {
                if !self.pending.iter().any(|known| known.id == request.id) {
                    self.pending.push(request);
                }
            } else {
                self.dismiss(&request);
            }
        }
    }

    pub(crate) fn answer(
        &mut self,
        now: Instant,
        request: &Request,
        picture: Option<Picture>,
        cost: Duration,
    ) -> Result<()> {
        self.answered.push(request.id);
        let now_ms = host_ms(now);
        match picture {
            Some(picture) => {
                if let Some(recorder) = &self.recorder {
                    recorder.note(Moment::Made {
                        id: request.current,
                        t: request.t,
                        cost_ms: ms(cost) as f32,
                        left_ms: (self.deadline(request) - now_ms) as f32,
                    });
                }
                let id = self.id();
                self.outputs.push_back(Kept {
                    id,
                    place: (request.current, request.t),
                    picture,
                });
                prune(&mut self.outputs, now, self.keep);
                self.pacer.generated(now_ms, request.id, id)?;
                average(&mut self.mid_ms, ms(cost));
                self.pacer
                    .cost_sample(now_ms, crate::framegen::STAGE_MID, ms(cost))
            }
            None => {
                self.note_skipped(request);
                self.pacer.skipped(request.id)
            }
        }
    }

    pub(crate) fn pair_cost(&mut self, now: Instant, cost: Duration) -> Result<()> {
        average(&mut self.pair_ms, ms(cost));
        self.pacer
            .cost_sample(host_ms(now), crate::framegen::STAGE_PAIR, ms(cost))
    }

    pub(crate) fn present_cost(&mut self, now: Instant, cost: Duration) -> Result<()> {
        self.pacer
            .cost_sample(host_ms(now), crate::framegen::STAGE_PRESENT, ms(cost))
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Result<Option<(Picture, bool)>> {
        let tick = self.pacer.tick(host_ms(now))?;
        self.show(tick)
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Result<Option<(Picture, bool)>> {
        let tick = self.pacer.poll(host_ms(now))?;
        self.show(tick)
    }

    pub(crate) fn next_due(&self) -> Option<Instant> {
        let ms = self.pacer.next_due()?;
        Some(epoch() + Duration::from_secs_f64(ms.max(0.) / 1000.))
    }

    fn show(&mut self, tick: Tick) -> Result<Option<(Picture, bool)>> {
        self.last = tick;
        self.anchor = None;
        if tick.requests > 0 {
            let requests = self.pacer.requests()?;
            self.queue(requests);
        }
        if tick.has_present == 0 {
            return Ok(None);
        }
        let pictures = if tick.frame_kind == 0 {
            &self.sources
        } else {
            &self.outputs
        };
        let Some(kept) = pictures.iter().rev().find(|kept| kept.id == tick.frame_id) else {
            self.missing += 1;
            return Ok(None);
        };
        let (picture, place) = (kept.picture.clone(), kept.place);
        self.anchor = self
            .sources
            .iter()
            .rev()
            .find(|kept| kept.id == place.0)
            .map(|kept| kept.picture.arrived);
        self.forget_before(place);
        Ok(Some((picture, tick.frame_kind != 0)))
    }

    fn forget_before(&mut self, place: Place) {
        let read = 2 + usize::from(self.lookahead);
        let reads = |id: u32| self.pushed.iter().rev().take(read).any(|&read| read == id);
        let announced = self.announced;
        self.sources
            .retain(|kept| kept.place >= place || reads(kept.id) || announced == Some(kept.id));
        // The shown output itself is already cloned into present, so
        // dropping it here frees its texture for the pool at once.
        // Sources keep >= above: the pair still reads the shown one.
        self.outputs.retain(|kept| kept.place > place);
    }

    pub(crate) fn status(&self) -> &'static str {
        static NAMES: OnceLock<Vec<String>> = OnceLock::new();
        let names = NAMES.get_or_init(|| {
            ["Starting".to_owned(), "Native x1".to_owned()]
                .into_iter()
                .chain((2..=32).map(|factor| format!("Interpolation x{factor}")))
                .collect()
        });
        &names[(self.last.factor as usize).min(names.len() - 1)]
    }

    pub(crate) fn report(&mut self) -> String {
        self.pacer.report()
    }

    pub(crate) fn report_timing(&self) -> (u64, f64, f64) {
        self.pacer.report_timing()
    }

    pub(crate) fn pacer_trace(&self) -> String {
        self.pacer.trace()
    }
}

fn is_slow(was: bool, interval: f64) -> bool {
    interval >= if was { SLOW_MS.start } else { SLOW_MS.end }
}

fn holds_x2(options: &PacerOptions) -> bool {
    options.mode == 0
        && options.low_latency == 1
        && options.limit_to_display == 1
        && options.max_factor >= 2
}

fn average(value: &mut f64, sample: f64) {
    *value = if *value > 0.0 {
        *value + (sample - *value) * 0.1
    } else {
        sample
    };
}

fn prune(pictures: &mut VecDeque<Kept>, now: Instant, keep: usize) {
    while pictures.len() > keep
        || (pictures.len() > 4
            && pictures
                .front()
                .is_some_and(|kept| now.saturating_duration_since(kept.picture.arrived) > KEEP_AGE))
    {
        pictures.pop_front();
    }
}

fn matches(request: &Request, pair: (Option<u32>, Option<u32>)) -> bool {
    (Some(request.previous), Some(request.current)) == pair
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests;
