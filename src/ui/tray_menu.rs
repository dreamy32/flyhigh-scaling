use gpui::{
    App, Bounds, Context, FontWeight, KeyDownEvent, Window, WindowBounds, WindowKind,
    WindowOptions, div, prelude::*, px, size,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};

use super::{
    Panel,
    kit::{self, Glyph, MENU_ITEM_HEIGHT, MenuItem, menu_divider},
    theme::{self, color, theme},
};

const WIDTH: f32 = 240.;
const HEIGHT: f32 = 2. * (1. + 6.) + 4. * MENU_ITEM_HEIGHT + 2. * 13. + 5. * GAP;
const GAP: f32 = 2.;

pub(super) struct TrayMenu {
    panel: gpui::WeakEntity<Panel>,
    root: gpui::FocusHandle,
}

pub(super) fn create(panel: &gpui::Entity<Panel>, cx: &mut App) {
    let origin = cx
        .primary_display()
        .map(|display| display.bounds().origin)
        .unwrap_or_default();
    let panel = panel.clone();
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                origin,
                size(px(WIDTH), px(HEIGHT)),
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        |window, cx| {
            if let Ok(hwnd) = crate::window_chrome::hwnd(window) {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                    );
                }
                let round = DWMWCP_ROUND;
                unsafe {
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        (&raw const round).cast(),
                        size_of_val(&round) as u32,
                    );
                }
                crate::tray::set_menu(hwnd);
            }
            window.on_window_should_close(cx, |_, _| {
                crate::tray::hide_menu();
                false
            });
            cx.new(|cx| {
                let root = cx.focus_handle();
                let focus = root.clone();
                cx.observe_window_activation(window, move |_, window, cx| {
                    if window.is_window_active() {
                        // Rest on the root so Tab reaches the first item
                        // and Esc closes, however the menu was opened.
                        window.focus(&focus);
                        cx.notify();
                    } else {
                        crate::tray::hide_menu();
                    }
                })
                .detach();
                TrayMenu {
                    panel: panel.downgrade(),
                    root,
                }
            })
        },
    );
}

impl Render for TrayMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (running, starting) = self.panel.upgrade().map_or((false, false), |panel| {
            let panel = panel.read(cx);
            (
                panel.running() && panel.starting.is_none(),
                panel.starting.is_some(),
            )
        });
        let state = if starting {
            "Starting…"
        } else if running {
            "Running"
        } else {
            "Stopped"
        };
        let close = |_: &mut Window| crate::tray::hide_menu();
        let panel = self.panel.clone();
        let toggle = move |_: &_, window: &mut Window, cx: &mut App| {
            if let Some(panel) = panel.upgrade() {
                panel.update(cx, |panel, cx| panel.toggle_playback(cx));
            }
            close(window);
        };
        div()
            .size_full()
            .track_focus(&self.root)
            .on_key_down(cx.listener(
                |_: &mut Self, event: &KeyDownEvent, window: &mut Window, cx| {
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
                            cx.stop_propagation();
                            crate::tray::hide_menu();
                        }
                        _ => {}
                    }
                },
            ))
            .capture_any_mouse_down(|_, window, _| {
                if kit::set_keyboard_focus(false) {
                    window.refresh();
                }
            })
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .border_1()
            .border_color(color(t.divider))
            .bg(color(t.menu))
            .font_family(theme::BODY)
            .text_color(color(t.text))
            .child(
                div()
                    .h(px(MENU_ITEM_HEIGHT))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        gpui::svg()
                            .path("flyhigh-mark.svg")
                            .size(px(16.))
                            .text_color(color(t.text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("FlyHighScaling"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(color(t.muted))
                            .child(state),
                    ),
            )
            .child(menu_divider(&t))
            .child(MenuItem::new(
                "tray-playback",
                if running || starting {
                    Glyph::Stop
                } else {
                    Glyph::Play
                },
                if starting {
                    "Cancel"
                } else if running {
                    "Stop"
                } else {
                    "Start"
                },
                toggle,
            ))
            .child(if crate::tray::shown() {
                MenuItem::new(
                    "tray-hide",
                    Glyph::Screen,
                    "Hide FlyHighScaling",
                    move |_, window, _| {
                        crate::tray::hide();
                        close(window);
                    },
                )
            } else {
                MenuItem::new(
                    "tray-open",
                    Glyph::Screen,
                    "Open FlyHighScaling",
                    move |_, window, _| {
                        crate::tray::show();
                        close(window);
                    },
                )
            })
            .child(menu_divider(&t))
            .child(MenuItem::new(
                "tray-exit",
                Glyph::Power,
                "Exit",
                move |_, window, _| {
                    close(window);
                    crate::tray::exit();
                },
            ))
    }
}
