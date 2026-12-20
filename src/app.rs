use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    capture::{self, Source, Target},
    diagnostics,
    framegen::EngineInstallation,
    preferences::{self, AppMatch, AppRate, Generation, MatchBy, Mode, Preferences},
    session::Session,
};

pub(crate) struct FlyHighScaling {
    pub(crate) windows: Vec<Source>,
    pub(crate) monitors: Vec<Source>,
    pub(crate) prefs: Preferences,
    saved: Preferences,
    pub(crate) settings_error: Option<String>,
    pub(crate) displays: HashSet<Target>,
    pub(crate) enabled: Arc<AtomicBool>,
    pub(crate) hotkeys: crate::hotkeys::Hotkeys,
    pub(crate) debug: Arc<AtomicBool>,
    pub(crate) engine: Option<EngineInstallation>,
    pub(crate) engine_error: Option<String>,
    pub(crate) source_error: Option<String>,
    pub(crate) sessions: HashMap<Target, Session>,
    /// Stopped sessions whose supervisor is still tearing down.
    /// Dropping a Session only asks it to stop; a replacement on
    /// the same target waits here until the old one is finished,
    /// or two captures/overlays overlap. Never joined on the UI
    /// thread: reconcile just reaps finished entries.
    dying: Vec<(Target, Session)>,
    started: HashMap<Target, Generation>,
    /// Failed sessions restart with backoff instead of latching
    /// dead until a manual toggle: target -> (failures, next try).
    restarts: HashMap<Target, (u32, Instant)>,
    active_apps: HashMap<Target, String>,
}

impl FlyHighScaling {
    pub(crate) fn new() -> Self {
        crate::resources::start();
        let found = EngineInstallation::find();
        let engine_error = found.as_ref().err().map(|error| format!("{error:#}"));
        if let Some(error) = &engine_error {
            diagnostics::event("error", "engine.missing", None, error);
        }
        let engine = found.ok();
        std::thread::spawn(EngineInstallation::forget_downloads);
        let loaded = preferences::path().and_then(|p| Preferences::read(&p));
        let settings_error = loaded
            .as_ref()
            .err()
            .map(|e| format!("Could not load settings: {e}"));
        let prefs = loaded.unwrap_or_default();
        crate::framegen::set_adapter(prefs.gpu.clone());
        crate::present::set_counter(!prefs.hide_fps);
        crate::present::set_hud(prefs.hud);
        crate::present::set_uncapped(prefs.uncapped);
        crate::recording::recover();
        crate::recording::set(prefs.record);
        let mut app = Self {
            windows: Vec::new(),
            monitors: Vec::new(),
            saved: prefs.clone(),
            settings_error,
            displays: HashSet::new(),
            enabled: Arc::new(AtomicBool::new(false)),
            hotkeys: crate::hotkeys::Hotkeys::start(prefs.hotkeys),
            debug: Arc::new(AtomicBool::new(prefs.debug)),
            prefs,
            engine,
            engine_error,
            source_error: None,
            sessions: HashMap::new(),
            dying: Vec::new(),
            started: HashMap::new(),
            restarts: HashMap::new(),
            active_apps: HashMap::new(),
        };
        app.refresh();
        app
    }

    pub(crate) fn refresh(&mut self) {
        self.source_error = None;
        match capture::windows() {
            Ok(windows) => self.windows = windows,
            Err(error) => {
                diagnostics::event("warn", "sources.windows_failed", None, format!("{error:#}"));
                self.source_error = Some(format!("Window discovery: {error}"));
            }
        }
        match capture::monitors() {
            Ok(monitors) => {
                self.displays = resolve_displays(&monitors, &self.prefs.monitors, &self.displays);
                self.monitors = monitors;
            }
            Err(error) => {
                diagnostics::event(
                    "warn",
                    "sources.monitors_failed",
                    None,
                    format!("{error:#}"),
                );
                self.source_error = Some(format!("Display discovery: {error}"));
            }
        }
        self.reconcile();
    }

    pub(crate) fn set_generation(&mut self, generation: Generation) {
        if self.prefs.generation == generation {
            return;
        }
        self.prefs.generation = generation;
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn active(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub(crate) fn add_application(&mut self, path: &str, title: Option<&str>) {
        if self.prefs.add_application(path, title) {
            self.save_preferences();
            self.restarts.clear();
            self.reconcile();
        }
    }

    pub(crate) fn remove_application(&mut self, path: &str) {
        self.prefs.applications.remove(path);
        self.prefs.rates.remove(path);
        self.prefs.matching.remove(path);
        self.prefs.app_settings.remove(path);
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_match(&mut self, key: &str, by: MatchBy) {
        let mut rule = self.prefs.matching.get(key).cloned().unwrap_or_default();
        if by == MatchBy::Title && rule.title.is_none() {
            let Some(source) = self.window_of(key) else {
                return;
            };
            rule.title = Some(source.label.clone());
        }
        rule.by = by;
        if rule == AppMatch::default() {
            self.prefs.matching.remove(key);
        } else {
            self.prefs.matching.insert(key.to_owned(), rule);
        }
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn window_of(&self, key: &str) -> Option<&Source> {
        let rule = self.prefs.rule(key);
        self.windows
            .iter()
            .find(|source| rule.matches(&source.application, &source.label))
    }

    pub(crate) fn set_rate(&mut self, path: &str, rate: Option<AppRate>) {
        match rate {
            Some(rate) => self.prefs.rates.insert(path.to_owned(), rate),
            None => self.prefs.rates.remove(path),
        };
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_app_settings(&mut self, path: &str, own: preferences::AppSettings) {
        if own == preferences::AppSettings::default() {
            self.prefs.app_settings.remove(path);
        } else {
            self.prefs.app_settings.insert(path.to_owned(), own);
        }
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_gpu(&mut self, selector: Option<String>) {
        if self.prefs.gpu == selector {
            return;
        }
        self.prefs.gpu = selector.clone();
        self.save_preferences();
        crate::framegen::set_adapter(selector);
        self.stop_sessions();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_preview(&mut self, preview: bool) {
        self.prefs.preview = preview;
        self.save_preferences();
        self.stop_sessions();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_uncapped(&mut self, uncapped: bool) {
        self.prefs.uncapped = uncapped;
        crate::present::set_uncapped(uncapped);
        self.save_preferences();
        self.stop_sessions();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_tearing(&mut self, tearing: bool) {
        self.prefs.tearing = tearing;
        self.save_preferences();
        self.stop_sessions();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn set_record(&mut self, record: bool) {
        self.prefs.record = record;
        crate::recording::set(record);
        self.save_preferences();
        self.stop_sessions();
        self.restarts.clear();
        self.reconcile();
    }

    pub(crate) fn save_preferences(&mut self) {
        self.debug.store(self.prefs.debug, Ordering::Release);
        crate::present::set_counter(!self.prefs.hide_fps);
        crate::present::set_hud(self.prefs.hud);
        match preferences::path().and_then(|path| self.prefs.save(&self.saved, &path)) {
            Ok(()) => {
                self.saved = self.prefs.clone();
                self.settings_error = None;
            }
            Err(e) => {
                diagnostics::event("error", "settings.save_failed", None, e.to_string());
                self.settings_error = Some(format!("Could not save settings: {e}"));
            }
        }
    }

    pub(crate) fn toggle_source(&mut self, mode: Mode, target: Target, application: &str) {
        match mode {
            Mode::Applications => {
                if self.prefs.applications.contains(application) {
                    return self.remove_application(application);
                }
                return self.add_application(application, None);
            }
            Mode::Monitors => {
                let select = !self.displays.remove(&target);
                if select {
                    self.displays.insert(target);
                }
                if let Some(key) = self
                    .monitors
                    .iter()
                    .find(|m| m.target == target)
                    .and_then(|m| m.monitor_key.as_ref())
                {
                    if select {
                        self.prefs.monitors.insert(key.clone());
                    } else {
                        self.prefs.monitors.remove(key);
                    }
                }
            }
        }
        self.save_preferences();
        self.restarts.clear();
        self.reconcile();
    }

    /// Park every live session in `dying`, asking each supervisor
    /// to stop: moving a Session does not drop it, so without the
    /// explicit stop it would never finish.
    fn stop_sessions(&mut self) {
        for (target, session) in self.sessions.drain().collect::<Vec<_>>() {
            session.stop();
            self.dying.push((target, session));
        }
        self.started.clear();
    }

    pub(crate) fn reconcile(&mut self) {
        self.dying.retain(|(_, session)| !session.finished());
        let Some(engine) = self.engine.clone().filter(|_| self.active()) else {
            self.stop_sessions();
            self.active_apps.clear();
            return;
        };
        let wanted: HashMap<Target, Generation> = match self.prefs.mode {
            Mode::Applications => {
                self.active_apps = capture::application_targets(&self.prefs.rules());
                self.active_apps
                    .iter()
                    .map(|(target, path)| (*target, self.prefs.generation_for(path)))
                    .collect()
            }
            Mode::Monitors => {
                self.active_apps.clear();
                let monitors = &self.monitors;
                let prefs = &self.prefs;
                self.displays
                    .iter()
                    .map(|target| {
                        let key = monitors
                            .iter()
                            .find(|source| source.target == *target)
                            .and_then(|source| source.monitor_key.as_deref());
                        let generation = key.map_or(prefs.generation, |key| {
                            prefs.generation_for(&Preferences::monitor_rate_key(key))
                        });
                        (*target, generation)
                    })
                    .collect()
            }
        };
        for target in self.sessions.keys().copied().collect::<Vec<_>>() {
            // A dead session (device lost, sleep, resize error) used
            // to stay in the map forever: wanted never changed, so
            // reconcile never restarted it. Park it in `dying` and
            // retry with backoff; a healthy session clears its
            // failure count.
            let keep = {
                let session = &self.sessions[&target];
                if session.age() > Duration::from_secs(30) && session.healthy() {
                    // Half a minute with frames and no error earns a
                    // clean slate; without this, four sleeps over the
                    // app's life make every later restart wait the
                    // maximum backoff. Age alone must not clear it:
                    // a session that died at 31 s is not healthy.
                    self.restarts.remove(&target);
                }
                if session.failed() {
                    let failures = self.restarts.get(&target).map_or(0, |(n, _)| *n) + 1;
                    // 1 s, 2, 4, 8, 16, 32, then a 60 s cap: a
                    // permanently unavailable capture must not spin
                    // a restart cycle every 8 s forever. Any manual
                    // toggle or setter clears the gate at once.
                    let delay = Duration::from_millis((500_u64 << failures.min(7)).min(60_000));
                    self.restarts
                        .insert(target, (failures, Instant::now() + delay));
                    false
                } else {
                    match (self.started.get(&target), wanted.get(&target)) {
                        (Some(had), Some(want)) if had == want => true,
                        (Some(had), Some(want)) if had.live_change(want) => {
                            match session.set_pacing(*want) {
                                Ok(()) => {
                                    self.started.insert(target, *want);
                                    true
                                }
                                Err(error) => {
                                    diagnostics::event(
                                        "warn",
                                        "pacer.options_failed",
                                        None,
                                        format!("{error:#}"),
                                    );
                                    false
                                }
                            }
                        }
                        (Some(had), Some(want)) if had.rebuild_change(want) => {
                            session.rebuild(*want);
                            self.started.insert(target, *want);
                            true
                        }
                        _ => false,
                    }
                }
            };
            if !keep {
                self.started.remove(&target);
                if let Some(session) = self.sessions.remove(&target) {
                    session.stop();
                    self.dying.push((target, session));
                }
            }
        }
        self.restarts
            .retain(|target, _| wanted.contains_key(target));
        let started = &mut self.started;
        for (target, generation) in wanted {
            if self
                .restarts
                .get(&target)
                .is_some_and(|(_, at)| Instant::now() < *at)
            {
                continue;
            }
            // The previous session on this target is still tearing
            // down; starting now would overlap two captures and
            // overlays. A later reconcile starts it once finished.
            if self
                .dying
                .iter()
                .any(|(dying, session)| *dying == target && !session.finished())
            {
                continue;
            }
            self.sessions.entry(target).or_insert_with(|| {
                started.insert(target, generation);
                Session::start(
                    target,
                    self.prefs.preview,
                    self.prefs.tearing || self.prefs.uncapped,
                    self.debug.clone(),
                    engine.clone(),
                    generation,
                    self.prefs.gpu.clone(),
                )
            });
        }
    }

    pub(crate) fn sessions_of(&self, application: &str) -> Vec<&Session> {
        let front =
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize;
        let mut targets: Vec<&Target> = self
            .active_apps
            .iter()
            .filter(|(_, path)| *path == application)
            .map(|(target, _)| target)
            .collect();
        targets.sort_by_key(|target| {
            let raw = match **target {
                Target::Window(raw) | Target::Monitor(raw) => raw,
            };
            (raw != front, raw)
        });
        targets
            .into_iter()
            .filter_map(|target| self.sessions.get(target))
            .collect()
    }

    pub(crate) fn session_for(&self, source: &Source) -> Option<&Session> {
        match self.prefs.mode {
            Mode::Applications => self.active_apps.iter().find_map(|(target, app)| {
                self.prefs
                    .rule(app)
                    .matches(&source.application, &source.label)
                    .then(|| self.sessions.get(target))
                    .flatten()
            }),
            Mode::Monitors => self.sessions.get(&source.target),
        }
    }
}

fn resolve_displays(
    sources: &[Source],
    saved: &HashSet<String>,
    previous: &HashSet<Target>,
) -> HashSet<Target> {
    sources
        .iter()
        .filter(|s| {
            s.monitor_key
                .as_ref()
                .map_or_else(|| previous.contains(&s.target), |key| saved.contains(key))
        })
        .map(|s| s.target)
        .collect()
}

#[cfg(test)]
mod tests;
