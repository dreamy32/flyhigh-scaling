use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::capture::AppRule;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Applications,
    Monitors,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MatchBy {
    #[default]
    Executable,
    Title,
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AppMatch {
    pub by: MatchBy,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Appearance {
    #[default]
    Light,
    Dark,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Page {
    Sources,
    Settings,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputRate {
    #[default]
    Auto,
    Multiplier,
    Display,
    Fps,
    Warp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AppRate {
    Auto(u32),
    Fixed(u32),
    Display,
    Fps(u32),
    Warp,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AppSettings {
    pub quality: Option<Quality>,
    pub render_scale: Option<u32>,
    pub content: Option<Content>,
    pub protect_crosshair: Option<bool>,
    pub camera_warp: Option<bool>,
    pub warp_fov: Option<u32>,
    pub mouse_path: Option<bool>,
    pub gpu_limit: Option<u32>,
}

impl AppSettings {
    pub(crate) fn apply(self, generation: Generation) -> Generation {
        Generation {
            quality: self.quality.unwrap_or(generation.quality),
            render_scale: self.render_scale.unwrap_or(generation.render_scale),
            content: self.content.unwrap_or(generation.content),
            protect_crosshair: self
                .protect_crosshair
                .unwrap_or(generation.protect_crosshair),
            camera_warp: self.camera_warp.unwrap_or(generation.camera_warp),
            warp_fov: self.warp_fov.unwrap_or(generation.warp_fov),
            mouse_path: self.mouse_path.unwrap_or(generation.mouse_path),
            gpu_limit: self.gpu_limit.unwrap_or(generation.gpu_limit),
            ..generation
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Content {
    #[default]
    Auto,
    Game,
    Video,
    Anime,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Repair {
    #[default]
    Off,
    Safe,
    Strong,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Quality {
    Fast,
    #[default]
    Normal,
    Maximum,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Model {
    #[default]
    Auto,
    #[serde(rename = "flyhighfg2")]
    Full,
    #[serde(rename = "flyhighfg2s")]
    Light,
    #[serde(rename = "flyhighfg")]
    First,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Blend {
    #[default]
    Regions,
    Pixels,
    Soft,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MotionPath {
    #[default]
    Auto,
    Curved,
    Straight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GpuPriority {
    #[default]
    Auto,
    Realtime,
    High,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HudCorner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HudColor {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HudBackground {
    #[default]
    Off,
    Translucent,
    Solid,
}

impl HudBackground {
    pub(crate) fn opacity(self) -> f32 {
        match self {
            Self::Off => 0.,
            Self::Translucent => 0.55,
            Self::Solid => 0.92,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct HudStyle {
    pub corner: HudCorner,
    pub size: u32,
    pub color: HudColor,
    pub background: HudBackground,
}

impl Default for HudStyle {
    fn default() -> Self {
        Self {
            corner: HudCorner::TopLeft,
            size: 100,
            color: HudColor::Auto,
            background: HudBackground::Off,
        }
    }
}

impl HudStyle {
    pub(crate) fn scale(&self) -> f32 {
        self.size.clamp(50, 200) as f32 / 100.
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Preset {
    Default,
    LowestLatency,
    Balanced,
    MaximumQuality,
}

impl Preset {
    pub(crate) const ALL: [Self; 4] = [
        Self::Default,
        Self::LowestLatency,
        Self::Balanced,
        Self::MaximumQuality,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::LowestLatency => "Lowest latency",
            Self::Balanced => "Balanced",
            Self::MaximumQuality => "Maximum quality",
        }
    }

    pub(crate) fn apply(self, generation: &mut Generation) {
        let defaults = Generation::default();
        *generation = Generation {
            max_factor: generation.max_factor,
            factor: generation.factor,
            fps: generation.fps,
            // Camera warp is a per-game feel choice (and needs the game's FOV),
            // not part of a quality preset: never silently switch it off.
            camera_warp: generation.camera_warp,
            warp_fov: generation.warp_fov,
            mouse_path: generation.mouse_path,
            // Warp-only is the same choice expressed as a rate: a
            // preset must not silently switch it off either.
            rate: if generation.rate == OutputRate::Warp {
                OutputRate::Warp
            } else {
                defaults.rate
            },
            ..defaults
        };
        match self {
            Self::LowestLatency => {
                generation.quality = Quality::Fast;
                if generation.rate != OutputRate::Warp {
                    generation.rate = OutputRate::Multiplier;
                }
                generation.factor = 2;
                generation.spread = 25;
                generation.content = Content::Game;
                generation.gpu_priority = GpuPriority::Realtime;
                generation.render_scale = 0;
                // Camera warp stays as the user set it: it is experimental
                // and must never be switched on by a preset or a default.
            }
            Self::Default => generation.max_factor = defaults.max_factor,
            Self::Balanced | Self::MaximumQuality => {
                generation.quality = if self == Self::Balanced {
                    Quality::Normal
                } else {
                    Quality::Maximum
                };
                if self == Self::MaximumQuality {
                    generation.render_scale = 100;
                }
                generation.max_factor = 8;
                generation.spread = 100;
                generation.even_pacing = true;
            }
        }
    }

    pub(crate) fn of(generation: &Generation) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| {
            let mut applied = *generation;
            preset.apply(&mut applied);
            applied == *generation
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Generation {
    pub rate: OutputRate,
    pub max_factor: u32,
    pub factor: u32,
    pub fps: u32,
    pub content: Content,
    pub quality: Quality,
    pub limit_to_display: bool,
    pub keep_static: bool,
    pub static_frames: u32,
    pub repair: Repair,
    pub camera_warp: bool,
    pub warp_fov: u32,
    pub even_pacing: bool,
    pub gpu_priority: GpuPriority,
    pub protect_crosshair: bool,
    pub render_scale: u32,
    pub spread: u32,
    pub gpu_limit: u32,
    pub model: Model,
    pub blend: Blend,
    pub pin_hud: bool,
    pub motion_path: MotionPath,
    pub mouse_path: bool,
}

impl Default for Generation {
    fn default() -> Self {
        Self {
            rate: OutputRate::Auto,
            max_factor: 4,
            factor: 2,
            fps: 144,
            content: Content::Auto,
            quality: Quality::Normal,
            limit_to_display: true,
            keep_static: true,
            static_frames: 8,
            repair: Repair::Off,
            camera_warp: false,
            warp_fov: 106,
            even_pacing: false,
            gpu_priority: GpuPriority::Auto,
            protect_crosshair: true,
            render_scale: 0,
            spread: 0,
            gpu_limit: 0,
            model: Model::Auto,
            blend: Blend::Regions,
            pin_hud: true,
            motion_path: MotionPath::Auto,
            mouse_path: false,
        }
    }
}

impl Generation {
    pub(crate) const FACTORS: std::ops::RangeInclusive<u32> = 2..=32;
    const FACTOR_STOPS: [u32; 13] = [2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 20, 24, 32];

    pub(crate) fn step_factor(factor: u32, up: bool) -> Option<u32> {
        if up {
            Self::FACTOR_STOPS.into_iter().find(|&stop| stop > factor)
        } else {
            Self::FACTOR_STOPS
                .into_iter()
                .rev()
                .find(|&stop| stop < factor)
        }
    }

    pub(crate) fn factor_ceiling(&self) -> u32 {
        self.ceiling(0)
    }

    /// The largest factor this rate can ask for. Display and FPS
    /// promise a rate, not a factor: a 30 fps source on a 360 Hz
    /// monitor needs x12 whatever "Up to" says (that row is not even
    /// shown for Display), so the ceiling comes from the rate and
    /// the slowest source worth interpolating. `refresh_hz` 0 means
    /// unknown (estimates), falling back to the factor fields.
    pub(crate) fn ceiling(&self, refresh_hz: u32) -> u32 {
        let wanted = match self.rate {
            OutputRate::Display if refresh_hz > 0 => refresh_hz.div_ceil(24),
            OutputRate::Fps => self.fps.div_ceil(24),
            _ => self.max_factor.max(self.factor),
        };
        wanted.clamp(1, *Self::FACTORS.end())
    }
    pub(crate) const FPS: [u32; 11] = [60, 90, 120, 144, 165, 180, 200, 240, 280, 360, 480];
    pub(crate) fn spread(&self, _polling: bool) -> f64 {
        // Auto used to mean 1.0 unless the tearing/polling path was active,
        // which held the real frame back for most of a source interval.
        // Half the interval is the latency/smoothness point the engine's own
        // measurements favour; Video still forces 1.0 in pacer options.
        match self.spread {
            0 => 0.5,
            percent => f64::from(percent.clamp(25, 100)) / 100.,
        }
    }

    pub(crate) fn stage_budget_ms(&self) -> f64 {
        const FLYHIGH: f64 = 6.;
        match self.gpu_limit {
            0 => FLYHIGH,
            percent => (f64::from(percent) / 100. * 1000. / 60.).min(FLYHIGH),
        }
    }

    pub(crate) fn live_change(&self, to: &Self) -> bool {
        let pacer_only = Self {
            rate: to.rate,
            max_factor: to.max_factor,
            factor: to.factor,
            fps: to.fps,
            limit_to_display: to.limit_to_display,
            spread: to.spread,
            gpu_limit: to.gpu_limit,
            ..*self
        };
        pacer_only == *to
            && self.stage_budget_ms() == to.stage_budget_ms()
            && !self.warp_only()
            && !to.warp_only()
    }

    pub(crate) fn rebuild_change(&self, to: &Self) -> bool {
        !self.warp_only() && !to.warp_only()
    }

    pub(crate) fn for_session(self) -> Self {
        let generation = self.clamped();
        Self {
            camera_warp: generation.camera_warp || generation.rate == OutputRate::Warp,
            ..generation
        }
    }

    pub(crate) fn render_percent(&self) -> u32 {
        match self.render_scale {
            0 => crate::gpu_cost::auto_scale_now(),
            percent => percent.clamp(25, 100),
        }
    }

    pub(crate) fn render_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let percent = self.render_percent();
        if percent >= 100 {
            return (width, height);
        }
        let side = |length: u32| {
            let scaled = (u64::from(length) * u64::from(percent) / 100) as u32;
            (scaled / 2 * 2).max(64).min(length)
        };
        (side(width), side(height))
    }

    pub(crate) fn warp_only(&self) -> bool {
        self.rate == OutputRate::Warp
    }

    pub(crate) fn clamped(self) -> Self {
        debug_assert!(Self::FPS.is_sorted());
        let factors = Self::FACTORS;
        Self {
            max_factor: self.max_factor.clamp(*factors.start(), *factors.end()),
            factor: self.factor.clamp(*factors.start(), *factors.end()),
            fps: self.fps.clamp(24, 1000),
            static_frames: self.static_frames.clamp(1, 255),
            warp_fov: self.warp_fov.clamp(10, 170),
            render_scale: if self.render_scale == 0 {
                0
            } else {
                self.render_scale.clamp(25, 100)
            },
            gpu_limit: if self.gpu_limit == 0 {
                0
            } else {
                self.gpu_limit.clamp(10, 90)
            },
            spread: if self.spread == 0 {
                0
            } else {
                self.spread.clamp(25, 100)
            },
            ..self
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub mode: Mode,
    pub applications: HashSet<String>,
    #[serde(deserialize_with = "readable")]
    pub rates: HashMap<String, AppRate>,
    #[serde(deserialize_with = "readable")]
    pub matching: HashMap<String, AppMatch>,
    #[serde(deserialize_with = "readable")]
    pub app_settings: HashMap<String, AppSettings>,
    pub monitors: HashSet<String>,
    pub debug: bool,
    pub record: bool,
    pub hide_fps: bool,
    pub hud: HudStyle,
    pub preview: bool,
    pub tearing: bool,
    pub uncapped: bool,
    pub page: Option<Page>,
    pub appearance: Appearance,
    pub advanced_generation: bool,
    pub hotkeys: crate::hotkeys::Bindings,
    pub close_quits: bool,
    pub gpu: Option<String>,
    pub generation: Generation,
}

fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    deserializer: D,
) -> Result<HashMap<String, T>, D::Error> {
    let stored = HashMap::<String, serde_json::Value>::deserialize(deserializer)?;
    Ok(stored
        .into_iter()
        .filter_map(|(application, value)| Some((application, serde_json::from_value(value).ok()?)))
        .collect())
}

pub(crate) fn folder() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA unavailable")?;
    Ok(PathBuf::from(base).join("FlyHighScaling"))
}

pub(crate) fn path() -> Result<PathBuf> {
    Ok(folder()?.join("settings.json"))
}

impl Preferences {
    pub(crate) fn rule(&self, key: &str) -> AppRule {
        let matching = self.matching.get(key);
        let title = matching
            .filter(|matching| matching.by == MatchBy::Title)
            .and_then(|matching| matching.title.as_deref());
        AppRule::new(key, title)
    }

    pub(crate) fn rules(&self) -> Vec<AppRule> {
        self.applications.iter().map(|key| self.rule(key)).collect()
    }

    pub(crate) fn add_application(&mut self, path: &str, title: Option<&str>) -> bool {
        let path = path.to_lowercase();
        let exe = crate::capture::exe_name(&path);
        if self
            .applications
            .iter()
            .any(|known| crate::capture::exe_name(known) == exe)
        {
            return false;
        }
        if let Some(title) = title.filter(|title| !title.trim().is_empty()) {
            self.matching.insert(
                path.clone(),
                AppMatch {
                    by: MatchBy::Executable,
                    title: Some(title.to_owned()),
                },
            );
        }
        self.applications.insert(path);
        true
    }

    pub(crate) fn monitor_rate_key(monitor: &str) -> String {
        format!("monitor:{monitor}")
    }

    pub(crate) fn generation_for(&self, application: &str) -> Generation {
        let g = self
            .app_settings
            .get(application)
            .map_or(self.generation, |own| own.apply(self.generation));
        match self.rates.get(application) {
            None => g,
            Some(&AppRate::Auto(max_factor)) => Generation {
                rate: OutputRate::Auto,
                max_factor,
                ..g
            },
            Some(&AppRate::Fixed(factor)) => Generation {
                rate: OutputRate::Multiplier,
                factor,
                ..g
            },
            Some(AppRate::Display) => Generation {
                rate: OutputRate::Display,
                ..g
            },
            Some(&AppRate::Fps(fps)) => Generation {
                rate: OutputRate::Fps,
                fps,
                ..g
            },
            Some(AppRate::Warp) => Generation {
                rate: OutputRate::Warp,
                ..g
            },
        }
        .clamped()
    }

    pub fn read(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, previous: &Self, path: &Path) -> Result<()> {
        let parent = path.parent().context("Missing settings directory")?;
        fs::create_dir_all(parent)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        let mut disk = match Self::read(path) {
            Err(e) if e.downcast_ref::<serde_json::Error>().is_some() => {
                let mut backup = tempfile::Builder::new()
                    .prefix("settings-damaged-")
                    .suffix(".json")
                    .tempfile_in(parent)?;
                std::io::copy(&mut fs::File::open(path)?, &mut backup)?;
                backup.as_file().sync_all()?;
                let (_, saved) = backup.keep()?;
                crate::diagnostics::event(
                    "warn",
                    "settings.recovered",
                    None,
                    saved.to_string_lossy(),
                );
                self.clone()
            }
            other => other?,
        };
        for (saved, before, after) in [
            (
                &mut disk.applications,
                &previous.applications,
                &self.applications,
            ),
            (&mut disk.monitors, &previous.monitors, &self.monitors),
        ] {
            saved.retain(|id| !before.contains(id) || after.contains(id));
            saved.extend(after.difference(before).cloned());
        }
        for application in previous.rates.keys().chain(self.rates.keys()) {
            if previous.rates.get(application) != self.rates.get(application) {
                match self.rates.get(application) {
                    Some(&rate) => disk.rates.insert(application.clone(), rate),
                    None => disk.rates.remove(application),
                };
            }
        }
        for application in previous.app_settings.keys().chain(self.app_settings.keys()) {
            if previous.app_settings.get(application) != self.app_settings.get(application) {
                match self.app_settings.get(application) {
                    Some(&own) => disk.app_settings.insert(application.clone(), own),
                    None => disk.app_settings.remove(application),
                };
            }
        }
        for application in previous.matching.keys().chain(self.matching.keys()) {
            if previous.matching.get(application) != self.matching.get(application) {
                match self.matching.get(application) {
                    Some(rule) => disk.matching.insert(application.clone(), rule.clone()),
                    None => disk.matching.remove(application),
                };
            }
        }
        if self.mode != previous.mode {
            disk.mode = self.mode;
        }
        if self.preview != previous.preview {
            disk.preview = self.preview;
        }
        if self.debug != previous.debug {
            disk.debug = self.debug;
        }
        if self.record != previous.record {
            disk.record = self.record;
        }
        if self.hide_fps != previous.hide_fps {
            disk.hide_fps = self.hide_fps;
        }
        if self.hud != previous.hud {
            disk.hud = self.hud;
        }
        if self.tearing != previous.tearing {
            disk.tearing = self.tearing;
        }
        if self.uncapped != previous.uncapped {
            disk.uncapped = self.uncapped;
        }
        if self.page != previous.page {
            disk.page = self.page;
        }
        if self.appearance != previous.appearance {
            disk.appearance = self.appearance;
        }
        if self.advanced_generation != previous.advanced_generation {
            disk.advanced_generation = self.advanced_generation;
        }
        if self.hotkeys != previous.hotkeys {
            disk.hotkeys = self.hotkeys;
        }
        if self.close_quits != previous.close_quits {
            disk.close_quits = self.close_quits;
        }
        if self.gpu != previous.gpu {
            disk.gpu = self.gpu.clone();
        }
        if self.generation != previous.generation {
            disk.generation = self.generation;
        }
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut pending, &disk)?;
        pending.write_all(b"\n")?;
        pending.as_file().sync_all()?;
        pending.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
