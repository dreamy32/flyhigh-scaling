use std::sync::atomic::Ordering;

use gpui::{
    App, ClickEvent, Context, Div, KeyDownEvent, SharedString, Window, deferred, div, prelude::*,
    px,
};

use super::{
    Panel,
    kit::{
        Button, CONTROL_HEIGHT, Chevron, Glyph, Lit, Row, Segmented, Stepper, Switch, choice_item,
        disclosure, group, keys, menu, menu_divider, menu_label, meter, meters, muted, notice,
        page, pop, section, stack, steady_digits, under_meters, within_window,
    },
    theme::{color, theme},
};
use crate::{
    hotkeys::Action,
    preferences::{
        Appearance, Blend, Content, Generation, GpuPriority, HudBackground, HudColor, HudCorner,
        HudStyle, Mode, Model, MotionPath, OutputRate, Preset, Quality, Repair,
    },
    vram,
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SettingsTab {
    #[default]
    Engine,
    Generation,
    Output,
    Diagnostics,
    Interface,
    Shortcut,
    About,
}

impl SettingsTab {
    const ALL: [Self; 7] = [
        Self::Engine,
        Self::Generation,
        Self::Output,
        Self::Diagnostics,
        Self::Interface,
        Self::Shortcut,
        Self::About,
    ];

    fn resettable(self) -> bool {
        !matches!(self, Self::Engine | Self::Diagnostics | Self::About)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Engine => "Engine",
            Self::Generation => "Generation",
            Self::Output => "Output",
            Self::Diagnostics => "Diagnostics",
            Self::Interface => "Interface",
            Self::Shortcut => "Shortcut",
            Self::About => "About",
        }
    }
}

pub(super) const GPU_LIMIT_HINT: &str = "The most of the GPU's time frame generation takes, 10 to 90%; the game and the rest of the computer keep the remainder. Fewer frames are generated, and below 36% each takes less work, rather than more time taken.\nAuto: FlyHigh's own, 90%.";

pub(super) fn gpu_limit_stepper<F>(id: &'static str, limit: u32, step: impl Fn(u32) -> F) -> Stepper
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let (down, up) = match limit {
        0 => (Some(90), None),
        90 => (Some(85), Some(0)),
        limit => ((limit > 10).then(|| limit - 5), Some(limit + 5)),
    };
    let label = match limit {
        0 => "Auto".to_owned(),
        limit => format!("{limit}%"),
    };
    Stepper::new(id, label)
        .down(down.map(&step))
        .up(up.map(&step))
}

impl Panel {
    pub(super) fn settings_bar(&self, cx: &mut Context<Self>) -> Div {
        let current = self.settings_tab;
        let reset = current.resettable().then(|| {
            let armed = self.reset_armed == Some(current);
            Button::new("reset-tab")
                .label(if armed {
                    "Click again to reset"
                } else {
                    "Reset to defaults"
                })
                .active(armed)
                .on_click(cx.listener(move |panel, _, window, cx| {
                    if panel.reset_armed == Some(current) {
                        panel.reset_armed = None;
                        panel.reset_tab(current, window, cx);
                    } else {
                        panel.arm_reset(current, cx);
                    }
                }))
        });
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_between()
            .child(
                SettingsTab::ALL
                    .into_iter()
                    .fold(Segmented::new().compact(), |pill, tab| {
                        pill.option(
                            SharedString::from(format!("settings-tab-{}", tab.name())),
                            tab.name(),
                            tab == current,
                            cx.listener(move |panel, _, _, cx| {
                                panel.settings_tab = tab;
                                panel.reset_armed = None;
                                panel.gpu_menu = false;
                                panel.preset_menu = false;
                                panel.model_menu = false;
                                if panel.recording.is_some() {
                                    panel.stop_recording(cx);
                                }
                                cx.notify();
                            }),
                        )
                    }),
            )
            .children(reset)
    }

    fn arm_reset(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.reset_armed = Some(tab);
        cx.notify();
        cx.spawn(async move |panel, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(4))
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if panel.reset_armed == Some(tab) {
                    panel.reset_armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn reset_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = crate::preferences::Preferences::default();
        match tab {
            SettingsTab::Generation => self.app.set_generation(defaults.generation),
            SettingsTab::Output => {
                if self.app.prefs.tearing != defaults.tearing {
                    self.app.set_tearing(defaults.tearing);
                }
                if self.app.prefs.preview != defaults.preview {
                    self.app.set_preview(defaults.preview);
                }
                if self.app.prefs.uncapped != defaults.uncapped {
                    self.app.set_uncapped(defaults.uncapped);
                }
                self.app.prefs.hide_fps = defaults.hide_fps;
                self.app.prefs.debug = defaults.debug;
                self.app.prefs.hud = defaults.hud;
                self.app.save_preferences();
            }
            SettingsTab::Interface => {
                self.app.prefs.close_quits = defaults.close_quits;
                self.app.prefs.hide_discord = defaults.hide_discord;
                self.set_appearance(defaults.appearance, window, cx);
            }
            SettingsTab::Shortcut => {
                self.app.prefs.hotkeys = defaults.hotkeys;
                self.app.save_preferences();
                self.app.hotkeys.apply(self.app.prefs.hotkeys);
            }
            SettingsTab::Engine | SettingsTab::Diagnostics | SettingsTab::About => {}
        }
        cx.notify();
    }

    pub(super) fn settings_page(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        page()
            .children(
                self.app
                    .settings_error
                    .clone()
                    .map(|error| notice(error, &t)),
            )
            .child(match self.settings_tab {
                SettingsTab::Engine => self.engines(cx),
                SettingsTab::Generation => self.generation(cx),
                SettingsTab::Output => self.output(cx),
                SettingsTab::Diagnostics => self.diagnostics(cx),
                SettingsTab::Interface => self.interface(cx),
                SettingsTab::Shortcut => self.shortcut(cx),
                SettingsTab::About => self.about(cx),
            })
    }

    fn engines(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let version = self
            .app
            .engine
            .as_ref()
            .map_or(crate::framegen::FLYHIGH_VERSION, |engine| &engine.version);
        let release = engine_release(version);
        let hint = "The engine that makes the new frames: a small neural network that draws, on the GPU, the frames between the game's own.\nIt comes with FlyHighScaling, in the version this FlyHighScaling is tested with.";
        let row = match &self.app.engine {
            Some(engine) => Row::new("engine", format!("FlyHigh {}", engine.version))
                .hint(hint)
                .meta("Included")
                .end(
                    Button::new("engine-release")
                        .inset()
                        .icon(Glyph::GitHub)
                        .label("Release")
                        .on_click(move |_, _, cx| cx.open_url(&release)),
                ),
            None => Row::new("engine", "FlyHigh")
                .hint(hint)
                .dimmed(true)
                .meta("Missing"),
        };
        stack()
            .children(self.app.engine_error.clone().map(|error| notice(error, &t)))
            .child(group([row, self.gpu_row(cx)], &t))
    }

    fn preset_row(&self, g: &Generation, cx: &mut Context<Self>) -> Row {
        let t = theme(cx);
        let preset = Preset::of(g);
        let open = self.preset_menu;
        let picker = dropdown(
            "preset",
            preset.map_or("Custom", Preset::label).into(),
            open,
            &t,
            cx.listener(|panel, _, _, cx| {
                cx.stop_propagation();
                panel.gpu_menu = false;
                panel.model_menu = false;
                panel.preset_menu = !panel.preset_menu;
                cx.notify();
            }),
        );
        let popup = open.then(|| {
            let mut items = menu(&t)
                .id("preset-menu")
                .occlude()
                .w(px(320.))
                .child(menu_label("Preset", &t));
            for option in Preset::ALL {
                let hint = match option {
                    Preset::Default => "as installed",
                    Preset::LowestLatency => "least delay",
                    Preset::Balanced => "steadier pace",
                    Preset::MaximumQuality => "best picture",
                };
                if option == Preset::LowestLatency {
                    items = items.child(menu_divider(&t));
                }
                items = items.child(choice_item(
                    SharedString::from(format!("preset-{option:?}")),
                    option.label(),
                    preset == Some(option),
                    Some(hint.into()),
                    Some(
                        cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                            panel.preset_menu = false;
                            let mut generation = panel.app.prefs.generation;
                            option.apply(&mut generation);
                            panel.app.set_generation(generation);
                            cx.notify();
                        }),
                    ),
                    &t,
                ));
            }
            items = items.child(menu_divider(&t)).child(choice_item(
                "preset-custom",
                "Custom",
                preset.is_none(),
                Some("set by hand".into()),
                None::<fn(&ClickEvent, &mut Window, &mut App)>,
                &t,
            ));
            deferred(pop(items)).with_priority(2)
        });
        Row::new("preset", "Preset")
            .hint("Sets everything on this page at once, Advanced too.\nDefault: as FlyHighScaling comes, low delay in games.\nLowest latency: the least delay, at a less even pace.\nBalanced: a steadier pace, for a little more delay.\nMaximum quality: Balanced with the best picture, for the most GPU time.\nCustom: any setting changed by hand.")
            .end(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(picker)
                    .children(popup),
            )
    }

    fn model_row(&self, current: Model, cx: &mut Context<Self>) -> Row {
        const MODELS: [(Model, &str, &str); 4] = [
            (Model::Auto, "Auto", "fits your GPU"),
            (Model::Full, "FlyHighFG2", "best picture"),
            (Model::Light, "FlyHighFG2s", "lightest"),
            (Model::First, "FlyHighFG", "previous"),
        ];
        let t = theme(cx);
        let open = self.model_menu;
        let label = MODELS
            .iter()
            .find(|(model, ..)| *model == current)
            .map_or("", |(_, label, _)| label);
        let picker = dropdown(
            "model",
            label.into(),
            open,
            &t,
            cx.listener(|panel, _, _, cx| {
                cx.stop_propagation();
                panel.gpu_menu = false;
                panel.preset_menu = false;
                panel.model_menu = !panel.model_menu;
                cx.notify();
            }),
        );
        let popup = open.then(|| {
            let mut items = menu(&t)
                .id("model-menu")
                .occlude()
                .w(px(280.))
                .child(menu_label("Model", &t));
            for (model, label, hint) in MODELS {
                items = items.child(choice_item(
                    SharedString::from(format!("model-{label}")),
                    label,
                    model == current,
                    Some(hint.into()),
                    Some(
                        cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                            panel.model_menu = false;
                            let mut generation = panel.app.prefs.generation;
                            generation.model = model;
                            panel.app.set_generation(generation);
                            cx.notify();
                        }),
                    ),
                    &t,
                ));
                if model == Model::Auto {
                    items = items.child(menu_divider(&t));
                }
            }
            deferred(within_window(items)).with_priority(2)
        });
        Row::new("model", "Model")
            .hint("The neural network that draws the new frames.\nFlyHighFG2: the best picture; follows large motion over the whole frame.\nFlyHighFG2s: a third of its size, for slower GPUs. Maximum quality runs as Normal on it.\nFlyHighFG: the one before them, to compare or where it suits a game better.\nAuto: FlyHighFG2, and FlyHighFG2s at Fast quality or where this GPU is too slow for FlyHighFG2.")
            .end(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(picker)
                    .children(popup),
            )
    }

    fn gpu_row(&self, cx: &mut Context<Self>) -> Row {
        let t = theme(cx);
        let picked = (self.app.prefs.gpu.as_deref())
            .and_then(|choice| crate::adapters::chosen(&self.gpus, choice));
        let chosen = picked.map(|gpu| gpu.selector.clone());
        let current: SharedString =
            picked.map_or_else(|| "Automatic".into(), |gpu| gpu.name.clone().into());
        let open = self.gpu_menu;
        let picker = dropdown(
            "gpu",
            current,
            open,
            &t,
            cx.listener(|panel, _, _, cx| {
                cx.stop_propagation();
                panel.preset_menu = false;
                panel.model_menu = false;
                panel.gpu_menu = !panel.gpu_menu;
                cx.notify();
            }),
        );
        let choose = |selector: Option<String>| {
            cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                panel.gpu_menu = false;
                panel.app.set_gpu(selector.clone());
                cx.notify();
            })
        };
        let popup = open.then(|| {
            let mut items = menu(&t)
                .id("gpu-menu")
                .occlude()
                .w(px(320.))
                .child(menu_label("GPU", &t))
                .child(choice_item(
                    "gpu-auto",
                    "Automatic",
                    chosen.is_none(),
                    None,
                    Some(choose(None)),
                    &t,
                ));
            for (index, gpu) in self.gpus.iter().enumerate() {
                items = items.child(choice_item(
                    ("gpu-choice", index),
                    gpu.name.clone(),
                    chosen.as_deref() == Some(gpu.selector.as_str()),
                    None,
                    Some(choose(Some(gpu.selector.clone()))),
                    &t,
                ));
            }
            deferred(pop(items)).with_priority(2)
        });
        Row::new("gpu-row", "GPU").end(
            div()
                .relative()
                .flex_shrink_0()
                .child(picker)
                .children(popup),
        )
    }

    fn generation(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let g = self.app.prefs.generation;
        let preset_row = self.preset_row(&g, cx);
        let model_row = self.model_row(g.model, cx);
        let set = |change: fn(&mut Generation)| {
            cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                let mut generation = panel.app.prefs.generation;
                change(&mut generation);
                panel.app.set_generation(generation);
                cx.notify();
            })
        };
        type Choice = (&'static str, &'static str, bool, fn(&mut Generation));
        let choice = |id, label, on, change| -> Choice { (id, label, on, change) };

        let rate = [
            choice("rate-auto", "Auto", g.rate == OutputRate::Auto, |g| {
                g.rate = OutputRate::Auto
            }),
            choice(
                "rate-fixed",
                "Fixed",
                g.rate == OutputRate::Multiplier,
                |g| g.rate = OutputRate::Multiplier,
            ),
            choice(
                "rate-display",
                "Refresh rate",
                g.rate == OutputRate::Display,
                |g| g.rate = OutputRate::Display,
            ),
            choice("rate-fps", "FPS", g.rate == OutputRate::Fps, |g| {
                g.rate = OutputRate::Fps
            }),
            choice("rate-warp", "Warp only", g.rate == OutputRate::Warp, |g| {
                g.rate = OutputRate::Warp
            }),
        ];
        let content = [
            choice("content-auto", "Auto", g.content == Content::Auto, |g| {
                g.content = Content::Auto
            }),
            choice("content-game", "Game", g.content == Content::Game, |g| {
                g.content = Content::Game
            }),
            choice("content-video", "Video", g.content == Content::Video, |g| {
                g.content = Content::Video
            }),
            choice("content-anime", "Anime", g.content == Content::Anime, |g| {
                g.content = Content::Anime
            }),
        ];
        let repair = [
            choice("repair-off", "Off", g.repair == Repair::Off, |g| {
                g.repair = Repair::Off
            }),
            choice("repair-safe", "Safe", g.repair == Repair::Safe, |g| {
                g.repair = Repair::Safe
            }),
            choice("repair-strong", "Strong", g.repair == Repair::Strong, |g| {
                g.repair = Repair::Strong
            }),
        ];
        let quality = [
            choice("quality-fast", "Fast", g.quality == Quality::Fast, |g| {
                g.quality = Quality::Fast
            }),
            choice(
                "quality-normal",
                "Normal",
                g.quality == Quality::Normal,
                |g| g.quality = Quality::Normal,
            ),
            choice(
                "quality-maximum",
                "Maximum",
                g.quality == Quality::Maximum,
                |g| g.quality = Quality::Maximum,
            ),
        ];
        let render_scale = [
            choice("scale-auto", "Auto", g.render_scale == 0, |g| {
                g.render_scale = 0
            }),
            choice("scale-100", "100%", g.render_scale >= 100, |g| {
                g.render_scale = 100
            }),
            choice("scale-75", "75%", g.render_scale == 75, |g| {
                g.render_scale = 75
            }),
            choice("scale-50", "50%", g.render_scale == 50, |g| {
                g.render_scale = 50
            }),
        ];
        let warp_fov = [
            choice("fov-90", "90°", g.warp_fov == 90, |g| g.warp_fov = 90),
            choice("fov-103", "103°", g.warp_fov == 103, |g| g.warp_fov = 103),
            choice("fov-106", "106°", g.warp_fov == 106, |g| g.warp_fov = 106),
            choice("fov-120", "120°", g.warp_fov == 120, |g| g.warp_fov = 120),
        ];
        let blend = [
            choice("blend-regions", "Regions", g.blend == Blend::Regions, |g| {
                g.blend = Blend::Regions
            }),
            choice("blend-pixels", "Pixels", g.blend == Blend::Pixels, |g| {
                g.blend = Blend::Pixels
            }),
            choice("blend-soft", "Soft", g.blend == Blend::Soft, |g| {
                g.blend = Blend::Soft
            }),
        ];
        let motion_path = [
            choice(
                "path-auto",
                "Auto",
                g.motion_path == MotionPath::Auto,
                |g| g.motion_path = MotionPath::Auto,
            ),
            choice(
                "path-curved",
                "Curved",
                g.motion_path == MotionPath::Curved,
                |g| g.motion_path = MotionPath::Curved,
            ),
            choice(
                "path-straight",
                "Straight",
                g.motion_path == MotionPath::Straight,
                |g| g.motion_path = MotionPath::Straight,
            ),
        ];
        let gpu_priority = [
            choice(
                "priority-realtime",
                "Realtime",
                g.gpu_priority == GpuPriority::Realtime,
                |g| g.gpu_priority = GpuPriority::Realtime,
            ),
            choice(
                "priority-normal",
                "Normal",
                g.gpu_priority == GpuPriority::Normal,
                |g| g.gpu_priority = GpuPriority::Normal,
            ),
        ];
        let spread = [
            choice("spread-auto", "Auto", g.spread == 0, |g| g.spread = 0),
            choice("spread-25", "25%", g.spread == 25, |g| g.spread = 25),
            choice("spread-50", "50%", g.spread == 50, |g| g.spread = 50),
            choice("spread-75", "75%", g.spread == 75, |g| g.spread = 75),
            choice("spread-100", "100%", g.spread == 100, |g| g.spread = 100),
        ];
        let static_frames = [
            choice("static-4", "4 frames", g.static_frames == 4, |g| {
                g.static_frames = 4
            }),
            choice("static-8", "8 frames", g.static_frames == 8, |g| {
                g.static_frames = 8
            }),
            choice("static-16", "16 frames", g.static_frames == 16, |g| {
                g.static_frames = 16
            }),
        ];
        let pills = |options: &[Choice]| {
            options.iter().fold(
                Segmented::new().inset(),
                |pill, &(id, label, on, change)| pill.option(id, label, on, set(change)),
            )
        };

        let step = |factor: u32, up| Generation::step_factor(factor, up).is_some();
        let amount = match g.rate {
            OutputRate::Auto => Some(
                Row::new("max-factor", "Up to").end(
                    Stepper::new("max-factor-step", format!("x{}", g.max_factor))
                        .down(step(g.max_factor, false).then(|| {
                            set(|g| {
                                g.max_factor = Generation::step_factor(g.max_factor, false)
                                    .unwrap_or(g.max_factor)
                            })
                        }))
                        .up(step(g.max_factor, true).then(|| {
                            set(|g| {
                                g.max_factor = Generation::step_factor(g.max_factor, true)
                                    .unwrap_or(g.max_factor)
                            })
                        })),
                ),
            ),
            OutputRate::Multiplier => Some(
                Row::new("factor", "Multiplier").end(
                    Stepper::new("factor-step", format!("x{}", g.factor))
                        .down(step(g.factor, false).then(|| {
                            set(|g| {
                                g.factor =
                                    Generation::step_factor(g.factor, false).unwrap_or(g.factor)
                            })
                        }))
                        .up(step(g.factor, true).then(|| {
                            set(|g| {
                                g.factor =
                                    Generation::step_factor(g.factor, true).unwrap_or(g.factor)
                            })
                        })),
                ),
            ),
            OutputRate::Fps => Some(
                Row::new("fps", "Target").end(
                    Stepper::new("fps-step", format!("{} fps", g.fps))
                        .down(
                            Generation::FPS
                                .iter()
                                .any(|&fps| fps < g.fps)
                                .then(|| set(fps_down)),
                        )
                        .up(Generation::FPS
                            .iter()
                            .any(|&fps| fps > g.fps)
                            .then(|| set(fps_up))),
                ),
            ),
            OutputRate::Display | OutputRate::Warp => None,
        };

        let mut rows = vec![
            preset_row,
            Row::new("rate", "Output rate")
                .hint(
                    "How many frames go out.\nAuto: as many as your GPU keeps up with, up to the limit.\nFixed: always the multiplier you set.\nRefresh rate: as many as the monitor shows.\nFPS: the frame rate you set.\nWarp only: no new frames; the game's own, turned with the mouse on every refresh.",
                )
                .end(pills(&rate)),
        ];
        let field_of_view = Row::new("warp-fov", "Game field of view")
            .hint("The horizontal angle at 16:9. Some games give the vertical one: Minecraft's 90 is 120 here, its Normal (70) is 103.")
            .end(pills(&warp_fov));
        if g.warp_only() {
            rows.push(field_of_view);
            return stack().child(group(rows, &t));
        }
        rows.extend(amount);
        rows.push(
            Row::new("quality", "Quality")
                .hint(
                    "How much GPU time each new frame gets.\nFast: the lighter model on a smaller picture, motion a little coarser.\nNormal: FlyHigh's own balance.\nMaximum: motion found on a larger picture, small and fast things with it, for the most GPU time.",
                )
                .end(pills(&quality)),
        );
        rows.push(model_row);
        rows.push(
            Row::new("render-scale", "Render scale")
                .hint("The size new frames are made at, stretched back to the screen.\nLower costs the GPU less and shortens the delay on a slow one; the picture is softer.\nAuto: what this GPU affords, measured once.")
                .meta(if g.render_scale == 0 {
                    format!("{}%", crate::gpu_cost::auto_scale_now())
                } else {
                    String::new()
                })
                .end(pills(&render_scale)),
        );
        rows.push(
            Row::new("content", "Content")
                .hint(
                    "What is on the screen.\nAuto: Video in browsers and video players, Game elsewhere.\nGame: the least delay.\nVideo: a frame ahead for an even pace, about 100 ms later.\nAnime: Video, timed for drawings held over two or three frames.",
                )
                .end(pills(&content)),
        );
        let open = self.app.prefs.advanced_generation;
        let disclosure = disclosure(
            "advanced",
            "Advanced",
            open,
            &t,
            cx.listener(move |panel, _, _, cx| {
                panel.app.prefs.advanced_generation = !open;
                panel.app.save_preferences();
                cx.notify();
            }),
        );
        let video_only = Row::new("video-only", "Video only in browsers")
            .hint("In a browser, only the video in the page gets new frames, unless Content is Game. The rest of the page stays the browser's own, without delay.\nA video gets its new frames a moment after it starts, the largest one if there are several. One faster than about half the monitor's rate may not be found.\nOff: the whole window gets them, page and video together.")
            .end(Switch::new(g.video_only))
            .on_click(set(|g| g.video_only = !g.video_only));
        let experimental = stack()
            .child(section("Experimental", &t))
            .child(group([video_only], &t));
        if !open {
            return stack()
                .child(group(rows, &t))
                .child(disclosure)
                .child(experimental);
        }
        let (basic, mut rows) = (rows, Vec::new());
        let game = !matches!(g.content, Content::Video | Content::Anime);
        if game {
            rows.push(
                Row::new("blend", "Blending")
                    .badge("Recommended: Regions")
                    .hint("In games, what a new frame shows where the two frames it is made from disagree, as in fast motion.\nRegions: a whole region takes one of them, without double edges.\nPixels: each pixel takes one of them. Sharp, but seams can show.\nSoft: both mixed. No seams, but double edges can show.")
                    .end(pills(&blend)),
            );
            rows.push(
                Row::new("motion-path", "Motion path")
                    .badge("Recommended: Auto")
                    .hint("In games, how things move between two of the game's frames.\nCurved: speeding up or slowing down as they did just before.\nStraight: at one speed, in a straight line.\nAuto: Curved, but Straight in fast mouse turns while Camera warp is on.")
                    .end(pills(&motion_path)),
            );
        }
        rows.push(
            Row::new("repair", "Pattern repair")
                .badge("Recommended: Off")
                .hint(
                    "Repairs repeating patterns, such as fences, railings and window grids, that a camera pan can scramble.\nSafe: only where the motion clearly jumped by a pattern's step.\nStrong: more of them, better on drawn content, worse on filmed video.",
                )
                .end(pills(&repair)),
        );
        let gpu_limit = gpu_limit_stepper("gpu-limit-step", g.gpu_limit, |next| {
            cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                let mut generation = panel.app.prefs.generation;
                generation.gpu_limit = next;
                panel.app.set_generation(generation);
                cx.notify();
            })
        });
        rows.push(
            Row::new("gpu-priority", "GPU priority")
                .badge("Recommended: Realtime")
                .hint("Realtime: new frames go ahead of the game's work. Costs it FPS when it fills the GPU.\nNormal: gives that FPS back, new frames come a little later.")
                .end(pills(&gpu_priority)),
        );
        rows.push(
            Row::new("gpu-limit", "GPU limit")
                .hint(GPU_LIMIT_HINT)
                .end(gpu_limit),
        );
        rows.push(
            Row::new("limit", "Cap at refresh rate")
                .badge("Recommended")
                .hint("FlyHigh generates no more frames than the monitor can show.\nA monitor shows at most its refresh rate whatever is generated: off, the frames past it never reach the screen, and the GPU makes them for nothing.")
                .end(Switch::new(g.limit_to_display))
                .on_click(set(|g| g.limit_to_display = !g.limit_to_display)),
        );
        if game {
            rows.push(
                Row::new("spread", "Spread")
                    .hint("How evenly new frames are spaced. Lower: less delay. 100%: smoothest.")
                    .end(pills(&spread)),
            );
            rows.push(
                Row::new("even", "Even frame pacing")
                    .hint("In games whose frame rate wanders, the frames go out at an even pace. Smoother, about one game frame later.")
                    .end(Switch::new(g.even_pacing))
                    .on_click(set(|g| g.even_pacing = !g.even_pacing)),
            );
        }
        rows.push(
            Row::new("static", "Protect static UI")
                .badge("Recommended")
                .hint("Parts that stand still, such as a HUD, logos or subtitles, are not interpolated.")
                .end(Switch::new(g.keep_static))
                .on_click(set(|g| g.keep_static = !g.keep_static)),
        );
        if g.keep_static {
            rows.push(Row::new("static-frames", "Protect after").end(pills(&static_frames)));
        }
        if game {
            rows.push(
                Row::new("pin-hud", "Pin new HUD")
                    .badge("Recommended")
                    .hint("In games, a panel, an icon or a message that has just appeared stays put while the world moves behind it, before Protect static UI knows it.")
                    .end(Switch::new(g.pin_hud))
                    .on_click(set(|g| g.pin_hud = !g.pin_hud)),
            );
            rows.push(
                Row::new("crosshair", "Protect crosshair")
                    .badge("Recommended")
                    .hint("In games, the crosshair is never interpolated, so it stays still while the world turns behind it. Its shape is found by itself in a few seconds of looking around; until then a small cross in the middle of the picture is left out.")
                    .end(Switch::new(g.protect_crosshair))
                    .on_click(set(|g| g.protect_crosshair = !g.protect_crosshair)),
            );
        }
        rows.push(
            Row::new("warp", "Camera warp")
                .badge("Experimental")
                .hint("In games, the frame turns with the mouse at once, without interpolation's delay. Only while the game has the focus and hides the cursor.")
                .end(Switch::new(g.camera_warp))
                .on_click(set(|g| g.camera_warp = !g.camera_warp)),
        );
        if g.camera_warp {
            rows.push(field_of_view);
            if game {
                rows.push(
                    Row::new("mouse-path", "New frames follow the mouse")
                        .hint("Each new frame is drawn from where the mouse had turned the camera at its own moment, not from half way between the game's two frames. Shows below about 40 fps, when a turn speeds up or slows down.")
                        .end(Switch::new(g.mouse_path))
                        .on_click(set(|g| g.mouse_path = !g.mouse_path)),
                );
            }
        }
        stack()
            .child(group(basic, &t))
            .child(disclosure)
            .child(group(rows, &t))
            .child(experimental)
    }

    fn memory(&self, t: &super::theme::Theme) -> Option<(Div, bool)> {
        let gpu = self.chosen_gpu()?;
        if gpu.memory == 0 {
            return None;
        }
        let g = &self.app.prefs.generation;
        let held = crate::resources::latest().map_or(0, |sample| sample.vram);
        let others = crate::resources::adapter_used(&gpu.luid)
            .unwrap_or(held)
            .saturating_sub(held);
        let (ours, what) = if self.app.sessions.is_empty() {
            let engine = self.app.engine.as_ref()?;
            let (sizes, what) = self.estimated_sources();
            let sources = sizes.iter().try_fold(0, |sum, &size| {
                let estimate =
                    crate::gpu_cost::estimated(&gpu.selector, &engine.version, (*g).into(), size)?;
                Some(sum + estimate.bytes)
            })?;
            (held + sources, format!("Estimate for {what}"))
        } else {
            (held, "In use now".to_owned())
        };
        let total = gpu.memory;
        let share = |bytes: u64| bytes as f32 / total as f32;
        let row = Row::new("memory", "Video memory").meta(what).end(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(13.))
                .child(steady_digits(&vram::text(ours)).text_color(color(t.text)))
                .child(muted(format!("of {}", vram::capacity(total)), t)),
        );
        let over = ours + others > total;
        let legend = vec![
            (
                Some(t.accent),
                "FlyHighScaling".into(),
                vram::text(ours).into(),
            ),
            (
                Some(t.muted),
                "Other apps".into(),
                vram::text(others).into(),
            ),
            (
                None,
                "Free".into(),
                vram::text(total.saturating_sub(ours + others)).into(),
            ),
        ];
        Some((
            meter(
                "memory-meter",
                row,
                [(share(ours), t.accent), (share(others), t.muted)],
                legend,
                t,
            ),
            over,
        ))
    }

    pub(super) fn gpu_footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = theme(cx);
        let (time, fits) = self
            .gpu_time(&t)
            .map_or((None, None), |(time, fits)| (Some(time), Some(fits)));
        let (memory, over) = self
            .memory(&t)
            .map_or((None, false), |(m, over)| (Some(m), over));
        if time.is_none() && memory.is_none() {
            return None;
        }
        let slow = fits
            .is_some_and(|fits| fits < 2)
            .then(|| self.too_slow(&t, cx));
        Some(
            stack()
                .child(meters(time.into_iter().chain(memory), &t))
                .when(over, |card| {
                    card.child(under_meters(notice(
                        "More than the GPU's memory: lower the Quality, or close what else uses the GPU.",
                        &t,
                    )))
                })
                .children(slow.map(under_meters)),
        )
    }

    fn too_slow(&self, t: &super::theme::Theme, cx: &mut Context<Self>) -> Div {
        let g = &self.app.prefs.generation;
        let lightest = Preset::of(g) == Some(Preset::LowestLatency) && g.render_scale == 0;
        if lightest {
            return notice("Too slow on this GPU even at the lightest settings.", t);
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pr(px(4.))
            .child(notice("Too slow on this GPU: no frames generated.", t))
            .child(
                Button::new("lighten")
                    .label("Use lighter settings")
                    .on_click(cx.listener(|panel, _, _, cx| {
                        let mut generation = panel.app.prefs.generation;
                        Preset::LowestLatency.apply(&mut generation);
                        generation.render_scale = 0;
                        panel.app.set_generation(generation);
                        cx.notify();
                    })),
            )
    }

    fn chosen_gpu(&self) -> Option<&crate::adapters::Gpu> {
        (self.app.prefs.gpu.as_deref())
            .and_then(|choice| crate::adapters::chosen(&self.gpus, choice))
            .or_else(|| {
                crate::adapters::capture()
                    .and_then(|capture| crate::adapters::chosen(&self.gpus, &capture))
            })
            .or(self.gpus.first())
    }

    fn asked_factor(&self) -> Option<u32> {
        let g = &self.app.prefs.generation;
        let per_source = |rate: u32| ((rate as f32 / 60.).round() as u32).max(1);
        Some(match g.rate {
            OutputRate::Auto => g.max_factor,
            OutputRate::Multiplier => g.factor,
            OutputRate::Display => per_source(crate::gpu_cost::main_refresh()),
            OutputRate::Fps => per_source(g.fps),
            OutputRate::Warp => return None,
        })
    }

    pub(super) fn ease_live_cost(&mut self) {
        const EASE: f32 = 0.28;
        let live = self
            .app
            .sessions
            .values()
            .find_map(|session| session.live_cost());
        self.live_cost = live.map(|(cost, fps)| match self.live_cost {
            None => (cost, fps),
            Some((was, was_fps)) => {
                let ease = |from: f32, to: f32| from + (to - from) * EASE;
                (
                    crate::gpu_cost::Cost {
                        pair_ms: ease(was.pair_ms, cost.pair_ms),
                        mid_ms: ease(was.mid_ms, cost.mid_ms),
                    },
                    ease(was_fps, fps),
                )
            }
        });
    }

    pub(super) fn update_auto_scale(&self) {
        let (Some(engine), Some(gpu)) = (self.app.engine.as_ref(), self.chosen_gpu()) else {
            return;
        };
        let g = &self.app.prefs.generation;
        let Some(&size) = self.estimated_sources().0.first() else {
            return;
        };
        let Some(cost) = crate::gpu_cost::known(&gpu.selector, &engine.version, (*g).into(), size)
        else {
            return;
        };
        let full = crate::gpu_cost::from_scale(cost, g.render_percent());
        let scale = crate::gpu_cost::auto_scale(full, 60.);
        if self.app.sessions.is_empty() {
            crate::gpu_cost::set_auto_scale(scale);
        }
    }

    pub(super) fn follow_auto_scale(&mut self) {
        if self.app.prefs.generation.render_scale != 0 {
            self.auto_votes = None;
            return;
        }
        let Some((cost, fps)) = self.live_cost.filter(|_| !self.app.sessions.is_empty()) else {
            self.auto_votes = None;
            return;
        };
        let generating = self
            .app
            .sessions
            .values()
            .any(|session| session.status().contains("Interpolation"));
        if !generating {
            self.auto_votes = None;
            return;
        }
        let now = crate::gpu_cost::auto_scale_now();
        let wanted = crate::gpu_cost::auto_scale_live(cost, now, fps);
        if wanted == now {
            self.auto_votes = None;
            return;
        }
        let votes = match self.auto_votes {
            Some((was, count)) if was == wanted => count + 1,
            _ => 1,
        };
        if votes >= 3 {
            crate::gpu_cost::set_auto_scale(wanted);
            crate::diagnostics::event(
                "info",
                "render_scale.auto",
                None,
                format!(
                    "{now}% -> {wanted}%: pair {:.1} ms, in-between {:.1} at {fps:.0} fps",
                    cost.pair_ms, cost.mid_ms
                ),
            );
            self.auto_votes = None;
            self.live_cost = None;
        } else {
            self.auto_votes = Some((wanted, votes));
        }
    }

    pub(super) fn measure_costs(&mut self, cx: &mut Context<Self>) {
        if self.measuring || !self.app.sessions.is_empty() || self.asked_factor().is_none() {
            return;
        }
        let (Some(engine), Some(gpu)) = (self.app.engine.as_ref(), self.chosen_gpu()) else {
            return;
        };
        let generation = self.app.prefs.generation;
        let gpu = gpu.selector.clone();
        let version = engine.version.clone();
        let kind = crate::gpu_cost::Kind::from(generation);
        let Some(size) = self
            .estimated_sources()
            .0
            .into_iter()
            .find(|&size| crate::gpu_cost::estimated(&gpu, &version, kind, size).is_none())
        else {
            return;
        };
        let key = format!("{gpu} {version} {kind:?} {size:?}");
        if self.measure_failed.as_ref() == Some(&key) {
            return;
        }
        if crate::resources::latest().is_some_and(|sample| sample.gpu_all - sample.gpu > 0.3) {
            return;
        }
        self.measuring = true;
        let root = engine.root.clone();
        cx.spawn(async move |panel, cx| {
            let measured = cx
                .background_executor()
                .spawn(async move { crate::gpu_cost::measure(&root, &generation, size) })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.measuring = false;
                match measured {
                    Ok(estimate) => crate::gpu_cost::remember(&gpu, &version, kind, size, estimate),
                    Err(error) => {
                        crate::diagnostics::event(
                            "warn",
                            "gpu_cost.failed",
                            None,
                            format!("{error:#}"),
                        );
                        panel.measure_failed = Some(key);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn gpu_time(&self, t: &super::theme::Theme) -> Option<(Div, u32)> {
        let asked = self.asked_factor()?;
        let gpu = self.chosen_gpu()?;
        let engine = self.app.engine.as_ref()?;
        let g = &self.app.prefs.generation;
        let size = self.estimated_sources().0.first().copied()?;
        let running = !self.app.sessions.is_empty();
        let (cost, fps, what) = match self.live_cost.filter(|_| running) {
            Some((cost, fps)) => (cost, fps, format!("Now at {fps:.0} fps")),
            None => (
                crate::gpu_cost::known(&gpu.selector, &engine.version, (*g).into(), size)?,
                60.,
                "At 60 fps".to_owned(),
            ),
        };
        let row = Row::new("gpu-time", "GPU time").meta(what);
        let fit = crate::gpu_cost::fit(cost, asked, fps);
        let row = row.end(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(13.))
                .map(|end| {
                    if fit.fits >= fit.asked {
                        end.child(
                            div()
                                .text_color(color(t.text))
                                .child(format!("x{} fits", fit.asked)),
                        )
                    } else {
                        end.child(
                            div()
                                .text_color(color(t.text))
                                .child(format!("x{}", fit.fits)),
                        )
                        .child(muted(format!("of x{}", fit.asked), t))
                    }
                }),
        );
        let whole = (fit.pair_ms + fit.mids_ms).max(fit.room_ms);
        let ms = |ms: f32| format!("{ms:.1} ms");
        let in_betweens = match fit.asked - 1 {
            1 => "1 in-between".to_owned(),
            n => format!("{n} in-betweens"),
        };
        let legend = vec![
            (Some(t.accent), "Pair".into(), ms(fit.pair_ms).into()),
            (Some(t.muted), in_betweens.into(), ms(fit.mids_ms).into()),
            (
                None,
                format!("Room at {fps:.0} fps").into(),
                ms(fit.room_ms).into(),
            ),
        ];
        Some((
            meter(
                "gpu-time-meter",
                row,
                [
                    (fit.pair_ms / whole, t.accent),
                    (fit.mids_ms / whole, t.muted),
                ],
                legend,
                t,
            ),
            fit.fits,
        ))
    }

    fn estimated_sources(&self) -> (Vec<(u32, u32)>, String) {
        let (sizes, what) = self.estimated_source_sizes();
        let g = &self.app.prefs.generation;
        (
            sizes.into_iter().map(|size| g.render_size(size)).collect(),
            what,
        )
    }

    fn estimated_source_sizes(&self) -> (Vec<(u32, u32)>, String) {
        let plural = |count: usize, one: &str| {
            if count == 1 {
                format!("1 {one}")
            } else {
                format!("{count} {one}s")
            }
        };
        match self.app.prefs.mode {
            Mode::Monitors => {
                let sizes: Vec<_> = self
                    .app
                    .displays
                    .iter()
                    .filter_map(|&target| vram::capture_size(target))
                    .collect();
                if sizes.is_empty() {
                    (vec![vram::screen()], "1 monitor".into())
                } else {
                    let what = plural(sizes.len(), "monitor");
                    (sizes, what)
                }
            }
            Mode::Applications => {
                let rules = self.app.prefs.rules();
                let sizes: Vec<_> = self
                    .app
                    .windows
                    .iter()
                    .filter(|window| {
                        rules
                            .iter()
                            .any(|rule| rule.matches(&window.application, &window.label))
                    })
                    .filter_map(|window| vram::capture_size(window.target))
                    .filter(|&size| crate::session::supported(size))
                    .collect();
                if sizes.is_empty() {
                    (vec![vram::screen()], "a full-screen app".into())
                } else {
                    let what = plural(sizes.len(), "open app");
                    (sizes, what)
                }
            }
        }
    }

    fn output(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let preview = self.app.prefs.preview;
        let tearing = self.app.prefs.tearing;
        let uncapped = self.app.prefs.uncapped;
        let debug = self.app.debug.load(Ordering::Acquire);
        let hud = self.app.prefs.hud;
        let style = |options: &[(&'static str, &'static str, HudStyle)]| {
            options
                .iter()
                .fold(Segmented::new().inset(), |pill, &(id, label, chosen)| {
                    pill.option(
                        id,
                        label,
                        chosen == hud,
                        cx.listener(move |panel, _, _, cx| {
                            panel.app.prefs.hud = chosen;
                            panel.app.save_preferences();
                            cx.notify();
                        }),
                    )
                })
        };
        let corner = |corner| HudStyle { corner, ..hud };
        let size = |size| HudStyle { size, ..hud };
        let color = |color| HudStyle { color, ..hud };
        let background = |background| HudStyle { background, ..hud };
        let rows = [
                Row::new("tearing", "G-Sync / FreeSync")
                    .hint("Frames go to the screen at once instead of waiting for the next refresh. Smooth with G-Sync or FreeSync; without them the picture tears.")
                    .end(Switch::new(tearing))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.set_tearing(!tearing);
                        cx.notify();
                    })),
                Row::new("uncapped", "Uncapped")
                    .hint("Every generated frame goes to the screen at once, without waiting for the next refresh: the FPS counter goes past the refresh rate.\nThe monitor still refreshes at its own rate, so each refresh shows parts of several frames: the picture tears. The least delay.")
                    .end(Switch::new(uncapped))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.set_uncapped(!uncapped);
                        cx.notify();
                    })),
                Row::new("preview", "Preview window")
                    .end(Switch::new(preview))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.set_preview(!preview);
                        cx.notify();
                    })),
                Row::new("fps", "FPS counter")
                    .hint("Over the output: the source's frame rate, the output's, and the delay from the game to the screen.")
                    .end(Switch::new(!self.app.prefs.hide_fps))
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.app.prefs.hide_fps = !panel.app.prefs.hide_fps;
                        panel.app.save_preferences();
                        cx.notify();
                    })),
                Row::new("hud-motion", "Smoothness")
                    .hint("A line under the FPS counter, about the last two seconds.\nMotion like: the average frame rate, with each picture counted for as long as it stays on the screen. As many as the output has: perfectly even.\nLongest pause: the longest that one picture stayed.")
                    .end(Switch::new(hud.motion))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.prefs.hud.motion = !hud.motion;
                        panel.app.save_preferences();
                        cx.notify();
                    })),
                Row::new("debug", "Debug overlay")
                    .end(Switch::new(debug))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.prefs.debug = !debug;
                        panel.app.save_preferences();
                        cx.notify();
                    })),
                Row::new("hud-corner", "Overlay corner").end(style(&[
                    ("hud-top-left", "Top left", corner(HudCorner::TopLeft)),
                    ("hud-top-right", "Top right", corner(HudCorner::TopRight)),
                    ("hud-bottom-left", "Bottom left", corner(HudCorner::BottomLeft)),
                    ("hud-bottom-right", "Bottom right", corner(HudCorner::BottomRight)),
                ])),
                Row::new("hud-size", "Overlay size").end(style(&[
                    ("hud-75", "75%", size(75)),
                    ("hud-100", "100%", size(100)),
                    ("hud-125", "125%", size(125)),
                    ("hud-150", "150%", size(150)),
                ])),
                Row::new("hud-color", "Overlay color")
                    .hint("Auto: dark over a bright picture, light over a dark one.")
                    .end(style(&[
                        ("hud-auto", "Auto", color(HudColor::Auto)),
                        ("hud-light", "Light", color(HudColor::Light)),
                        ("hud-dark", "Dark", color(HudColor::Dark)),
                    ])),
                Row::new("hud-background", "Overlay background")
                    .hint("A plate under the overlay, in the text's opposite colour, so it reads over any picture.")
                    .end(style(&[
                        ("hud-back-off", "Off", background(HudBackground::Off)),
                        (
                            "hud-back-translucent",
                            "Translucent",
                            background(HudBackground::Translucent),
                        ),
                        ("hud-back-solid", "Solid", background(HudBackground::Solid)),
                    ])),
            ];
        stack().child(group(rows, &t))
    }

    fn diagnostics(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let record = self.app.prefs.record;
        let recorded = crate::recording::newest().map(|path| {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            Row::new("recorded", "Last recording")
                .meta(name.trim_start_matches("FlyHighScaling_").to_owned())
                .end(
                    Button::new("show-recording")
                        .inset()
                        .label("Show in folder")
                        .on_click(move |_, _, _| crate::recording::reveal(&path)),
                )
        });
        let recording = Row::new("record", "Record diagnostics")
            .hint("To find out why a game or a video lags. Writes down when each frame came from it and went to the screen, the load, this computer's parts, the settings and FlyHighScaling's log: no picture, no sound, no keys.\nWhen the session stops, or this is turned off, it becomes one file to send.")
            .end(Switch::new(record))
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.app.set_record(!record);
                cx.notify();
            }));
        let report = Row::new("report", "Report an issue")
            .hint("Opens a new issue on GitHub. Attach the diagnostic bundle to it.")
            .end(
                Button::new("report-issue")
                    .inset()
                    .icon(Glyph::GitHub)
                    .label("Open GitHub")
                    .on_click(|_, _, cx| {
                        cx.open_url(&format!("{}/issues/new", super::about::REPOSITORY))
                    }),
            );
        let carried = [
            ("bundle-1", "1", 1),
            ("bundle-3", "3", 3),
            ("bundle-5", "5", 5),
        ]
        .into_iter()
        .fold(Segmented::new().inset(), |pill, (id, label, count)| {
            pill.option(
                id,
                label,
                self.bundle_recordings == count,
                cx.listener(move |panel, _, _, cx| {
                    panel.bundle_recordings = count;
                    cx.notify();
                }),
            )
        });
        let carried = Row::new("bundle-recordings", "Recordings in the bundle")
            .hint("How many of the newest recordings go into the bundle. It stays small enough to attach to an issue on GitHub: older ones that do not fit are left out.")
            .end(carried);
        let logs = Row::new("logs", "Logs")
            .hint("FlyHighScaling's own log: what it did and what went wrong.")
            .end(
                Button::new("open-logs")
                    .inset()
                    .label("Open folder")
                    .on_click(|_, _, _| crate::diagnostics::reveal()),
            );
        let borders = Row::new("borders", "Show borders")
            .hint("A border around what FlyHighScaling covers at this moment, to see what it chose.\nGreen: a video it found in a browser, with Video only in browsers.\nBlue: a whole window or monitor.\nNo border: what you see is the app itself.")
            .end(Switch::new(self.app.prefs.show_borders))
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.app.prefs.show_borders = !panel.app.prefs.show_borders;
                panel.app.save_preferences();
                cx.notify();
            }));
        stack()
            .children(self.bundle_error.clone().map(|error| notice(error, &t)))
            .child(group([recording].into_iter().chain(recorded), &t))
            .child(group([self.bundle_row(cx), carried, logs, report], &t))
            .child(section("Developer options", &t))
            .child(group([borders], &t))
    }

    fn bundle_row(&self, cx: &mut Context<Self>) -> Row {
        let bundling = self.bundling;
        Row::new("bundle", "Diagnostic bundle")
            .hint("One file to attach to an issue: the settings, the log of this run and the one before, this computer's parts, the versions and the newest recordings. No picture, no sound, no keys.\nA path in a user's folder starts with ~ instead of C:\\Users\\<name>; the folder and program names after it stay. A recording still being written is left out: stop the session first.")
            .when_some(self.bundle.as_ref(), |row, path| {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                row.meta(name.trim_start_matches("FlyHighScaling_diagnostics_").to_owned())
            })
            .end(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(self.bundle.clone().map(|path| {
                        Button::new("show-bundle")
                            .inset()
                            .label("Show in folder")
                            .on_click(move |_, _, _| crate::recording::reveal(&path))
                    }))
                    .child(
                        Button::new("make-bundle")
                            .inset()
                            .label(if bundling { "Making…" } else { "Make" })
                            .disabled(bundling)
                            .on_click(cx.listener(|panel, _, _, cx| panel.make_bundle(cx))),
                    ),
            )
    }

    fn make_bundle(&mut self, cx: &mut Context<Self>) {
        let inputs = crate::recording::BundleInputs {
            settings: serde_json::to_value(&self.app.prefs).unwrap_or_default(),
            engine: self
                .app
                .engine
                .as_ref()
                .map(|engine| engine.version.clone()),
            engine_error: self.app.engine_error.clone(),
            gpu: self.chosen_gpu().map(|gpu| gpu.name.clone()),
            recordings: self.bundle_recordings,
        };
        self.bundling = true;
        self.bundle_error = None;
        cx.notify();
        cx.spawn(async move |panel, cx| {
            let made = cx
                .background_executor()
                .spawn(async move { crate::recording::bundle(inputs) })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                panel.bundling = false;
                match made {
                    Ok(path) => panel.bundle = Some(path),
                    Err(error) => {
                        panel.bundle_error = Some(format!("Could not make the bundle: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn interface(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let current = self.app.prefs.appearance;
        let pill = [
            ("theme-light", "Light", Appearance::Light),
            ("theme-dark", "Dark", Appearance::Dark),
            ("theme-system", "System", Appearance::System),
        ]
        .into_iter()
        .fold(Segmented::new().inset(), |pill, (id, label, appearance)| {
            pill.option(
                id,
                label,
                current == appearance,
                cx.listener(move |panel, _, window, cx| {
                    panel.set_appearance(appearance, window, cx)
                }),
            )
        });
        let to_tray = !self.app.prefs.close_quits;
        let discord = !self.app.prefs.hide_discord;
        stack().child(group(
            [
                Row::new("theme", "Theme").end(pill),
                Row::new("close-to-tray", "Close to tray")
                    .hint("The close button hides FlyHighScaling in the tray: it keeps running, and the tray icon's menu has Exit.")
                    .end(Switch::new(to_tray))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.prefs.close_quits = to_tray;
                        panel.app.save_preferences();
                        cx.notify();
                    })),
                Row::new("discord", "Discord status")
                    .hint("Shows your FPS in your Discord profile, without the game's name.")
                    .end(Switch::new(discord))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.app.prefs.hide_discord = discord;
                        panel.app.save_preferences();
                        panel.app.update_discord();
                        cx.notify();
                    })),
            ],
            &t,
        ))
    }

    fn shortcut(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let rows = Action::ALL.map(|action| {
            let binding = self.app.prefs.hotkeys.get(action);
            let recording = self.recording == Some(action);
            let refused = binding.is_some() && !recording && self.app.hotkeys.refused(action);
            let end = if recording {
                div()
                    .h(px(26.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(color(t.control_hover))
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.record_note.unwrap_or("Press the keys…"))
            } else if let Some(binding) = binding {
                keys(binding.caps(), &t)
            } else {
                muted("Not set", &t)
            };
            let row = Row::new(
                SharedString::from(format!("hotkey-{}", action.name())),
                action.name(),
            )
            .dimmed(refused)
            .when(refused, |row| row.meta("in use by another app"))
            .when(recording, |row| {
                row.meta("Esc to cancel, Backspace to clear")
            })
            .end(end)
            .active(recording)
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.record(action, window, cx);
            }));
            match action.hint() {
                Some(hint) => row.hint(hint),
                None => row,
            }
        });
        stack()
            .track_focus(&self.recorder)
            .on_key_down(cx.listener(Self::record_key))
            .on_mouse_down_out(cx.listener(|panel, _, _, cx| {
                if panel.recording.is_some() {
                    panel.stop_recording(cx);
                }
            }))
            .child(group(rows, &t))
    }

    fn record(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = Some(action);
        self.record_note = None;
        self.app.hotkeys.pause(true);
        window.focus(&self.recorder);
        cx.notify();
    }

    pub(super) fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.record_note = None;
        self.app.hotkeys.apply(self.app.prefs.hotkeys);
        cx.notify();
    }

    fn record_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.recording else {
            return;
        };
        cx.stop_propagation();
        let plain = !event.keystroke.modifiers.modified();
        match event.keystroke.key.as_str() {
            "escape" => self.stop_recording(cx),
            "backspace" | "delete" if plain => {
                self.app.prefs.hotkeys.set(action, None);
                self.app.save_preferences();
                self.stop_recording(cx);
            }
            _ => match crate::hotkeys::held() {
                Some(binding) if binding.usable() => {
                    self.app.prefs.hotkeys.set(action, Some(binding));
                    self.app.save_preferences();
                    self.stop_recording(cx);
                }
                Some(_) => {
                    self.record_note = Some("Add Ctrl, Alt or Win");
                    cx.notify();
                }
                None => {}
            },
        }
    }
}

pub(super) fn fps_down(g: &mut Generation) {
    if let Some(&fps) = Generation::FPS.iter().rev().find(|&&fps| fps < g.fps) {
        g.fps = fps;
    }
}

pub(super) fn fps_up(g: &mut Generation) {
    if let Some(&fps) = Generation::FPS.iter().find(|&&fps| fps > g.fps) {
        g.fps = fps;
    }
}

pub(super) fn dropdown(
    id: &'static str,
    current: SharedString,
    open: bool,
    t: &super::theme::Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Lit {
    let frame = div()
        .h(px(CONTROL_HEIGHT))
        .px(px(16.))
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(color(t.text))
        .cursor_pointer()
        .bg(color(if open { t.control_hover } else { t.background }));
    Lit::new(
        id,
        frame,
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .max_w(px(280.))
            .child(div().min_w_0().truncate().child(current))
            .child(Chevron::new(
                SharedString::from(format!("{id}-arrow")),
                open,
                12.,
            )),
    )
    .rest(t.muted_opacity)
    .active(open)
    .on_click(on_click)
}

fn engine_release(version: &str) -> String {
    let tag = if version.contains("-nightly") {
        "nightly".into()
    } else {
        format!("v{version}")
    };
    format!("https://github.com/getflyhigh/flyhigh-engine/releases/tag/{tag}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_link_leads_to_its_release() {
        assert!(engine_release("0.26.0").ends_with("/tag/v0.26.0"));
        assert!(engine_release("0.27.0-nightly.20261222+260ed47").ends_with("/tag/nightly"));
    }
}
