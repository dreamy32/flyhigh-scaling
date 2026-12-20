use std::{sync::atomic::Ordering, time::Duration};

use gpui::{
    App, Application, Bounds, Context, FontWeight, KeyDownEvent, MouseButton, SharedString, Task,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions, deferred, div,
    prelude::*, px, size,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

use crate::{
    app::FlyHighScaling,
    diagnostics,
    preferences::{Mode, Page},
};

mod about;
mod icons;
mod kit;
mod motion;
mod settings;
mod sources;
mod theme;
mod tray_menu;

use kit::{Glyph, Icon};
use theme::{Theme, color, theme};

const BRAND_WIDTH: f32 = kit::PAGE_INSET;
const MARK_SIZE: f32 = 26.;
const TAB_HEIGHT: f32 = 30.;
const TAB_INSET: f32 = 14.;
const BAR_HEIGHT: f32 = 48.;
const CAPTION_BUTTON_WIDTH: f32 = 46.;
const RESIZE_GRIP: f32 = 4.;
const PAGE_BAR_HEIGHT: f32 = BAR_HEIGHT;

pub(crate) fn run() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        if let Err(error) = theme::load_fonts(cx) {
            diagnostics::event("warn", "ui.fonts_failed", None, format!("{error:#}"));
        }
        let bounds = Bounds::centered(None, size(px(1000.), px(680.)), cx);
        cx.on_window_closed(|cx| {
            if !cx
                .windows()
                .iter()
                .any(|window| window.downcast::<Panel>().is_some())
            {
                cx.quit();
            }
        })
        .detach();
        let opened = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("FlyHighScaling".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(760.), px(560.))),
                show: false,
                ..Default::default()
            },
            |window, cx| {
                let panel = cx.new(|cx| Panel::new(window, cx));
                window.activate_window();
                panel
            },
        );
        if let Err(error) = opened {
            diagnostics::event("error", "ui.start_failed", None, error.to_string());
            cx.quit();
            return;
        }
        cx.activate(true);
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppMenu {
    Rate,
}

struct Starting {
    _task: Task<()>,
}

pub(crate) struct Panel {
    app: FlyHighScaling,
    page: Page,
    was_enabled: bool,
    starting: Option<Starting>,
    app_menu: Option<(String, AppMenu)>,
    gpu_menu: bool,
    gpus: Vec<crate::adapters::Gpu>,
    preset_menu: bool,
    model_menu: bool,
    tray: Option<crate::tray::Tray>,
    components_open: bool,
    settings_tab: settings::SettingsTab,
    menu_was_open: bool,
    recording: Option<crate::hotkeys::Action>,
    record_note: Option<&'static str>,
    recorder: gpui::FocusHandle,
    root: gpui::FocusHandle,
    measuring: bool,
    live_cost: Option<(crate::gpu_cost::Cost, f32)>,
    auto_votes: Option<(u32, u32)>,
    measure_failed: Option<String>,
    reset_armed: Option<settings::SettingsTab>,
    bundling: bool,
    bundle: Option<std::path::PathBuf>,
    diagnostics_error: Option<String>,
    add_dialog: bool,
    app_dialog: Option<String>,
    app_dialog_menu: Option<&'static str>,
    remove_armed: bool,
    add_picked: std::collections::HashSet<crate::capture::Target>,
}

impl Panel {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let app = FlyHighScaling::new();
        Theme::sync(app.prefs.appearance, window, cx);
        cx.observe_window_appearance(window, |panel, window, cx| {
            panel.apply_theme(window, cx);
            cx.notify();
        })
        .detach();
        // Recording a hotkey pauses the global hotkeys until it ends;
        // Alt+Tab away mid-recording must end it, not leave them paused
        // until the window happens to come back.
        cx.observe_window_activation(window, |panel, window, cx| {
            if !window.is_window_active() && panel.recording.is_some() {
                panel.stop_recording(cx);
            }
        })
        .detach();
        Self::poll(cx);
        let tray = crate::window_chrome::hwnd(window)
            .ok()
            .and_then(crate::tray::Tray::new);
        if tray.is_some() {
            cx.defer(|cx| {
                if let Some(panel) = cx
                    .windows()
                    .iter()
                    .find_map(|window| window.downcast::<Panel>())
                    .and_then(|window| window.entity(cx).ok())
                {
                    tray_menu::create(&panel, cx);
                }
            });
        }
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let Some(panel) = this.upgrade() else {
                return true;
            };
            let to_tray = {
                let panel = panel.read(cx);
                panel.tray.is_some() && !panel.app.prefs.close_quits
            };
            if to_tray && !crate::tray::exiting() {
                crate::tray::hide();
                return false;
            }
            panel.update(cx, |panel, _| panel.tray = None);
            true
        });

        let page = app.prefs.page.unwrap_or(if app.engine.is_some() {
            Page::Sources
        } else {
            Page::Settings
        });
        let panel = Self {
            app,
            page,
            was_enabled: false,
            starting: None,
            app_menu: None,
            add_dialog: false,
            app_dialog: None,
            app_dialog_menu: None,
            remove_armed: false,
            add_picked: Default::default(),
            gpu_menu: false,
            preset_menu: false,
            model_menu: false,
            gpus: crate::adapters::list(),
            tray,
            components_open: false,
            settings_tab: Default::default(),
            menu_was_open: false,
            recording: None,
            record_note: None,
            recorder: cx.focus_handle(),
            root: cx.focus_handle(),
            measuring: false,
            live_cost: None,
            auto_votes: None,
            measure_failed: None,
            reset_armed: None,
            bundling: false,
            bundle: crate::recording::newest_bundle(),
            diagnostics_error: None,
        };
        panel
    }

    fn poll(cx: &mut Context<Self>) {
        let clock = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            let mut tick = 0_u32;
            loop {
                // 50 ms: hotkeys and focus-follow used to wait up to 150 ms.
                // The expensive periodic work keeps its old cadence via the
                // tick multiples below.
                clock.timer(Duration::from_millis(50)).await;
                tick = tick.wrapping_add(1);
                let alive = entity.update(cx, |panel, cx| {
                    if tick.is_multiple_of(39) && panel.page == Page::Sources {
                        panel.app.refresh();
                        cx.notify();
                    }
                    if tick.is_multiple_of(21) {
                        panel.ease_live_cost();
                        if panel.page == Page::Settings
                            && panel.settings_tab == settings::SettingsTab::Generation
                        {
                            cx.notify();
                        }
                    }
                    if tick.is_multiple_of(39) {
                        panel.learn_costs();
                        panel.measure_costs(cx);
                        panel.update_auto_scale();
                        panel.follow_auto_scale();
                    }
                    if crate::recording::news() {
                        cx.notify();
                    }
                    let actions = panel.app.hotkeys.pressed();
                    let acted = !actions.is_empty();
                    for action in actions {
                        panel.hotkey(action, cx);
                    }
                    if tick.is_multiple_of(3) {
                        crate::tray::set_running(panel.running());
                    }
                    let enabled = panel.app.active();
                    if enabled || panel.was_enabled {
                        panel.app.reconcile();
                    }
                    if acted || (tick.is_multiple_of(3) && (enabled || panel.was_enabled)) {
                        cx.notify();
                    }
                    panel.was_enabled = enabled;
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn hotkey(&mut self, action: crate::hotkeys::Action, cx: &mut Context<Self>) {
        use crate::{
            hotkeys::Action,
            preferences::{Generation, OutputRate},
        };
        match action {
            Action::Playback => self.toggle_playback(cx),
            Action::FpsCounter => {
                self.app.prefs.hide_fps = !self.app.prefs.hide_fps;
                self.app.save_preferences();
            }
            Action::DebugOverlay => {
                self.app.prefs.debug = !self.app.prefs.debug;
                self.app.save_preferences();
            }
            Action::MoreFrames | Action::FewerFrames => {
                let up = action == Action::MoreFrames;
                let mut g = self.app.prefs.generation;
                let step = |value: u32| Generation::step_factor(value, up).unwrap_or(value);
                match g.rate {
                    OutputRate::Auto => g.max_factor = step(g.max_factor),
                    OutputRate::Multiplier => g.factor = step(g.factor),
                    OutputRate::Fps if up => settings::fps_up(&mut g),
                    OutputRate::Fps => settings::fps_down(&mut g),
                    OutputRate::Display | OutputRate::Warp => {}
                }
                self.app.set_generation(g);
            }
            Action::Window => {
                crate::tray::toggle(self.tray.is_some() && !self.app.prefs.close_quits)
            }
        }
        cx.notify();
    }

    fn running(&self) -> bool {
        self.app.enabled.load(Ordering::Acquire) || !self.app.sessions.is_empty()
    }

    fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        if self.starting.take().is_some() {
            cx.notify();
            return;
        }
        if self.running() {
            self.app.set_enabled(false);
            cx.notify();
            return;
        }
        let Some(engine) = self.app.engine.clone() else {
            self.set_page(Page::Settings, cx);
            return;
        };
        let load = cx
            .background_executor()
            .spawn(async move { crate::session::preload(&engine) });
        let task = cx.spawn(async move |entity, cx| {
            let loaded = load.await;
            let _ = entity.update(cx, |panel, cx| {
                if panel.starting.take().is_none() {
                    return;
                }
                if let Err(error) = &loaded {
                    // Enabling anyway would retry the load under
                    // GENERATION in every session, forever, by
                    // backoff. Say so and stay off.
                    diagnostics::event("error", "engine.load_failed", None, format!("{error:#}"));
                    panel.app.engine_error = Some(format!("{error:#}"));
                    cx.notify();
                    return;
                }
                panel.app.engine_error = None;
                panel.app.set_enabled(true);
                cx.notify();
            });
        });
        self.starting = Some(Starting { _task: task });
        cx.notify();
    }

    fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.stop_recording(cx);
        }
        self.page = page;
        self.gpu_menu = false;
        self.preset_menu = false;
        self.model_menu = false;
        self.app.prefs.page = Some(page);
        self.app.save_preferences();
        match page {
            Page::Sources => self.app.refresh(),
            Page::Settings => self.gpus = crate::adapters::list(),
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.app.prefs.mode = mode;
        self.app.save_preferences();
        self.app.reconcile();
        cx.notify();
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut App) {
        Theme::sync(self.app.prefs.appearance, window, cx);
    }

    /// Keyboard navigation for the whole panel: Tab walks the tab stops
    /// (every clickable kit control), Shift+Tab walks back, and Esc
    /// closes an open menu first, then a dialog. While a hotkey is
    /// being recorded the recorder's own handler stops propagation, so
    /// these keys never reach here.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "tab"
                if !modifiers.control
                    && !modifiers.alt
                    && !modifiers.platform
                    && !modifiers.function =>
            {
                cx.stop_propagation();
                window.prevent_default();
                let _ = kit::set_keyboard_focus(true);
                if modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
            }
            "escape" if !modifiers.modified() => {
                if self.gpu_menu
                    || self.preset_menu
                    || self.model_menu
                    || self.app_menu.is_some()
                    || self.app_dialog_menu.is_some()
                {
                    self.gpu_menu = false;
                    self.preset_menu = false;
                    self.model_menu = false;
                    self.app_menu = None;
                    self.app_dialog_menu = None;
                } else if self.add_dialog {
                    self.close_add_dialog();
                } else if self.app_dialog.is_some() {
                    self.close_app_dialog();
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }

    fn caption_buttons(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let button = |id: &'static str, glyph: Glyph, area: WindowControlArea| {
            let frame = div()
                .w(px(CAPTION_BUTTON_WIDTH))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area);
            kit::Lit::new(
                id,
                frame,
                div().child(Icon::new(glyph).color(t.text).size(10.)),
            )
            .rest(t.muted_opacity)
        };
        let maximize = if window.is_maximized() {
            Glyph::WindowRestore
        } else {
            Glyph::WindowMaximize
        };
        div()
            .h_full()
            .flex()
            .flex_shrink_0()
            .child(button(
                "caption-minimize",
                Glyph::WindowMinimize,
                WindowControlArea::Min,
            ))
            .child(button("caption-maximize", maximize, WindowControlArea::Max))
            .child(button(
                "caption-close",
                Glyph::WindowClose,
                WindowControlArea::Close,
            ))
    }

    fn set_appearance(
        &mut self,
        appearance: crate::preferences::Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.app.prefs.appearance = appearance;
        self.app.save_preferences();
        self.apply_theme(window, cx);
        cx.notify();
    }

    fn start_button(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let running = self.running() && self.starting.is_none();
        let ink = t.text;
        let mark = if self.starting.is_some() {
            div()
                .size(px(12.))
                .rounded_full()
                .border_2()
                .border_color(color(ink))
                .opacity(motion::pulse(
                    "starting".into(),
                    Duration::from_millis(900),
                    (0.3, 1.),
                    window,
                    cx,
                ))
                .into_any_element()
        } else if running {
            div()
                .size(px(10.))
                .rounded(px(2.))
                .bg(color(ink))
                .into_any_element()
        } else {
            Icon::new(Glyph::Play)
                .color(ink)
                .size(14.)
                .into_any_element()
        };
        let frame = div()
            .h(px(TAB_HEIGHT))
            .px(px(TAB_INSET))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer();
        let slot = div()
            .size(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .child(mark);
        kit::Lit::new("start", frame, slot)
            .rest(t.muted_opacity)
            .on_click(cx.listener(|panel, _, _, cx| panel.toggle_playback(cx)))
    }

    fn tabs(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let start = self.start_button(window, cx).into_any_element();
        let tab = |page: Page| {
            let (id, glyph, title) = match page {
                Page::Sources => ("tab-sources", Glyph::Screen, "Sources"),
                Page::Settings => ("tab-settings", Glyph::Settings, "Settings"),
            };
            let selected = page == self.page;
            let frame = div()
                .h(px(TAB_HEIGHT))
                .px(px(TAB_INSET))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded_full()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(t.text))
                .cursor_pointer()
                .when(selected, |tab| tab.bg(color(t.raised)));
            kit::Lit::new(
                id,
                frame,
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(Icon::new(glyph).color(t.text).size(14.))
                    .child(title),
            )
            .rest(if selected { 1. } else { t.muted_opacity })
            .on_click(cx.listener(move |panel, _, _, cx| panel.set_page(page, cx)))
        };
        let pill = div()
            .flex()
            .items_center()
            .p(px(2.))
            .rounded_full()
            .bg(color(t.control))
            .child(start)
            .child(tab(Page::Sources))
            .child(tab(Page::Settings));
        div()
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(pill)
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // With nothing focused, GPUI dispatches keys to the tree root
        // alone and the panel's Tab/Esc handler would never see them.
        // Keep the root focused as the resting state (it is not a tab
        // stop itself); this also recovers after the focused control
        // disappears, as when a menu closes under the keyboard.
        if window.focused(cx).is_none() {
            window.focus(&self.root);
        }
        let t = theme(cx);
        let dialog = self.add_dialog || self.app_dialog.is_some();
        let bar = t.bar(dialog);
        let drag = || {
            div()
                .absolute()
                .top(px(RESIZE_GRIP))
                .left_0()
                .right_0()
                .bottom_0()
                .window_control_area(WindowControlArea::Drag)
        };
        let (page_bar, content) = match self.page {
            Page::Sources => (self.sources_bar(cx), self.sources_page(cx)),
            Page::Settings => (self.settings_bar(cx), self.settings_page(cx)),
        };
        let footer = (self.page == Page::Settings
            && self.settings_tab == settings::SettingsTab::Generation)
            .then(|| self.gpu_footer(cx))
            .flatten();
        let view = match self.page {
            Page::Sources => "sources",
            Page::Settings => self.settings_tab.name(),
        };
        let menu_open = self.gpu_menu
            || self.preset_menu
            || self.model_menu
            || self.app_menu.is_some()
            || self.app_dialog_menu.is_some();
        if self.menu_was_open && !menu_open {
            window.on_next_frame(|window, _| crate::window_chrome::report_pointer(window));
        }
        self.menu_was_open = menu_open;
        let dismiss = menu_open.then(|| {
            deferred(
                div()
                    .id("menu-dismiss")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|panel, _, _, cx| {
                            panel.gpu_menu = false;
                            panel.preset_menu = false;
                            panel.model_menu = false;
                            panel.app_menu = None;
                            panel.app_dialog_menu = None;
                            cx.notify();
                        }),
                    ),
            )
            .with_priority(1)
        });

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .track_focus(&self.root)
            .on_key_down(cx.listener(Self::key_down))
            .capture_any_mouse_down(|_, window, _| {
                if kit::set_keyboard_focus(false) {
                    window.refresh();
                }
            })
            .font_family(theme::BODY)
            .text_size(px(14.))
            .text_color(color(t.text))
            .child(
                div()
                    .h(px(BAR_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .bg(color(bar))
                    .child(
                        div()
                            .w(px(BRAND_WIDTH))
                            .h_full()
                            .flex_shrink_0()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                gpui::svg()
                                    .path("flyhigh-mark.svg")
                                    .size(px(MARK_SIZE))
                                    .text_color(color(t.bar_mark(dialog))),
                            )
                            .child(drag()),
                    )
                    .child(self.tabs(window, cx))
                    .child(div().flex_1().h_full().relative().child(drag()))
                    .child(self.caption_buttons(window, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .flex_col()
                    .bg(color(t.background))
                    .children(self.add_dialog.then(|| {
                        deferred(kit::Appear::new("add-scrim", self.add_dialog_view(cx)))
                            .with_priority(3)
                    }))
                    .child(
                        div()
                            .h(px(PAGE_BAR_HEIGHT))
                            .flex_shrink_0()
                            .px(px(kit::PAGE_INSET))
                            .flex()
                            .items_center()
                            .child(page_bar),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{view}-scroll")))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(content),
                    )
                    .children(footer.map(|footer| {
                        div()
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(color(t.divider))
                            .px(px(kit::PAGE_INSET))
                            .py(px(kit::PAGE_INSET / 8.))
                            .child(footer)
                    }))
                    .children(self.app_dialog.clone().map(|path| {
                        kit::Appear::new("app-scrim", self.app_dialog_view(&path, cx))
                    })),
            )
            .children(dismiss)
    }
}

struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(match path {
            "github.svg" => Some(std::borrow::Cow::Borrowed(
                include_bytes!("../../assets/github.svg").as_slice(),
            )),
            "flyhigh-mark.svg" => Some(std::borrow::Cow::Borrowed(
                include_bytes!("../../assets/flyhigh-mark.svg").as_slice(),
            )),
            "check.svg" => Some(std::borrow::Cow::Borrowed(
                include_bytes!("../../assets/check.svg").as_slice(),
            )),
            "options.svg" => Some(std::borrow::Cow::Borrowed(
                include_bytes!("../../assets/options.svg").as_slice(),
            )),
            "chevron.svg" => Some(std::borrow::Cow::Borrowed(
                include_bytes!("../../assets/chevron.svg").as_slice(),
            )),
            _ => None,
        })
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
