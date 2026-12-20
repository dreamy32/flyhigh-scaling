use std::{mem::discriminant, path::Path};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, PathPromptOptions, SharedString,
    Stateful, deferred, div, prelude::*, px,
};

use super::{
    AppMenu, Panel,
    icons::app_icon,
    kit::{
        Button, CONTROL_HEIGHT, Glyph, Icon, MENU_ITEM_HEIGHT, MENU_ITEM_INSET, ROW_HEIGHT, Row,
        Segmented, Stepper, choice_item, empty_state, group, menu, menu_label, muted, notice, page,
        pop, slot,
    },
    theme::{Theme, color, theme},
};
use crate::{
    capture::exe_name,
    preferences::{AppRate, AppSettings, Content, Generation, MatchBy, Mode, Preferences, Quality},
};

impl Panel {
    pub(super) fn sources_bar(&self, cx: &mut Context<Self>) -> Div {
        let mode = self.app.prefs.mode;
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_between()
            .child(
                Segmented::new()
                    .option(
                        "mode-apps",
                        "Applications",
                        mode == Mode::Applications,
                        cx.listener(|panel, _, _, cx| panel.set_mode(Mode::Applications, cx)),
                    )
                    .option(
                        "mode-monitors",
                        "Monitors",
                        mode == Mode::Monitors,
                        cx.listener(|panel, _, _, cx| panel.set_mode(Mode::Monitors, cx)),
                    ),
            )
            .when(mode == Mode::Applications, |header| {
                header.child(self.add_button("add", false, cx))
            })
    }

    pub(super) fn sources_page(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let mode = self.app.prefs.mode;
        // The status line truncates; a session warning (frames going
        // through system memory) gets a notice of its own, once
        // however many sessions share it.
        let mut warnings: Vec<String> = Vec::new();
        for session in self.app.sessions.values() {
            if let Some(warning) = session.warning()
                && !warnings.contains(&warning)
            {
                warnings.push(warning);
            }
        }
        page()
            .gap(px(20.))
            .children(self.app.engine_error.clone().map(|error| notice(error, &t)))
            .children(
                self.app
                    .settings_error
                    .clone()
                    .map(|error| notice(error, &t)),
            )
            .children(self.app.source_error.clone().map(|error| notice(error, &t)))
            .children(warnings.into_iter().map(|warning| notice(warning, &t)))
            .child(match mode {
                Mode::Applications => self.applications(cx),
                Mode::Monitors => self.monitors(cx),
            })
    }

    fn add_button(&self, id: &'static str, inset: bool, cx: &mut Context<Self>) -> Button {
        let button = Button::new(id);
        let button = if inset { button.inset() } else { button };
        button
            .icon(Glyph::Plus)
            .label("Add")
            .on_click(cx.listener(|panel, _, _, cx| {
                cx.stop_propagation();
                panel.app_menu = None;
                panel.add_dialog = true;
                cx.notify();
            }))
    }

    fn apply_add_dialog(&mut self) {
        let picked: Vec<(String, String)> = self
            .app
            .windows
            .iter()
            .filter(|source| self.add_picked.contains(&source.target))
            .map(|source| (source.application.clone(), source.label.clone()))
            .collect();
        for (path, title) in picked {
            self.app.add_application(&path, Some(&title));
        }
        self.close_add_dialog();
    }

    fn close_add_dialog(&mut self) {
        self.add_dialog = false;
        self.add_picked.clear();
    }

    pub(super) fn add_dialog_view(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = theme(cx);
        let rules = self.app.prefs.rules();
        let added = |path: &str| {
            let exe = exe_name(path);
            rules.iter().any(|rule| exe_name(&rule.key) == exe)
        };
        let rows: Vec<AnyElement> = self
            .app
            .windows
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let already = added(&source.application);
                let picked = self.add_picked.contains(&source.target);
                let target = source.target;
                div()
                    .id(("add-window", index))
                    .h(px(ROW_HEIGHT))
                    .px(px(DIALOG_ROW_INSET))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(14.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .when(already, |icon| icon.opacity(0.45))
                            .child(app_icon(&source.application, CONTROL_HEIGHT, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(already, |text| text.opacity(0.45))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(source.label.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(color(t.muted))
                                    .child(exe_name(&source.application)),
                            ),
                    )
                    .when(already, |row| row.child(chip("Added", &t)))
                    .when(!already, |row| {
                        row.cursor_pointer()
                            .when(picked, |row| row.bg(color(t.hover)))
                            .hover(move |style| style.bg(color(t.hover)))
                            .child(pick_mark(picked, &t))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                if !panel.add_picked.remove(&target) {
                                    panel.add_picked.insert(target);
                                }
                                cx.notify();
                            }))
                    })
                    .into_any_element()
            })
            .collect();
        let list = if rows.is_empty() {
            div()
                .py(px(40.))
                .flex()
                .justify_center()
                .child(muted("No other apps running", &t))
                .into_any_element()
        } else {
            div()
                .id("add-running")
                .flex_1()
                .min_h_0()
                .px(px(DIALOG_INSET - DIALOG_ROW_INSET))
                .pb(px(DIALOG_INSET - DIALOG_ROW_INSET))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(rows)
                .into_any_element()
        };
        let card = div()
            .id("add-dialog")
            .w(px(560.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .rounded(px(22.))
            .border_1()
            .border_color(color(t.divider))
            .bg(color(t.card))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(DIALOG_INSET))
                    .pt(px(DIALOG_INSET))
                    .pb(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Add an application"),
                    )
                    .child(
                        Button::new("add-close")
                            .inset()
                            .icon(Glyph::Close)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.close_add_dialog();
                                cx.notify();
                            })),
                    ),
            )
            .child(menu_label("Running", &t).px(px(DIALOG_INSET)))
            .child(list)
            .child(
                div()
                    .p(px(DIALOG_INSET))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(color(t.divider))
                    .child(
                        Button::new("add-browse")
                            .inset()
                            .icon(Glyph::Folder)
                            .label("Browse for .exe…")
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.close_add_dialog();
                                panel.pick_applications(cx);
                            })),
                    )
                    .child(
                        Button::new("add-apply")
                            .label("Apply")
                            .primary()
                            .disabled(self.add_picked.is_empty())
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.apply_add_dialog();
                                cx.notify();
                            })),
                    ),
            )
            .map(|card| super::kit::Appear::new("add-card", card));
        scrim("add-scrim", card, &t).on_mouse_down(
            MouseButton::Left,
            cx.listener(|panel, _, _, cx| {
                panel.close_add_dialog();
                cx.notify();
            }),
        )
    }

    fn applications(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let chosen = &self.app.prefs.applications;
        if chosen.is_empty() {
            return empty_state(
                Glyph::Apps,
                "No applications yet",
                "Add a game from the apps that run, or browse for its .exe, then press Start.",
                Some(self.add_button("add-empty", true, cx).into_any_element()),
                &t,
            );
        }
        let mut added: Vec<&String> = chosen.iter().collect();
        added.sort_by_cached_key(|path| display_name(path).to_lowercase());

        let mut rows = Vec::new();
        for (index, path) in added.into_iter().enumerate() {
            let rate = self.app.prefs.rates.get(path).copied();
            let by_title = self
                .app
                .prefs
                .matching
                .get(path)
                .is_some_and(|rule| rule.by == MatchBy::Title);
            let mut row = Row::new(("app", index), display_name(path)).leading(app_icon(
                path,
                CONTROL_HEIGHT,
                cx,
            ));
            let sessions = self.app.sessions_of(path);
            row = match (sessions.first(), self.app.window_of(path)) {
                (Some(session), _) if sessions.len() > 1 => {
                    row.live(format!("{}   {} windows", session.status(), sessions.len()))
                }
                (Some(session), _) => row.live(session.status()),
                (None, Some(source)) => row.meta(source.label.clone()),
                (None, None) => row.meta("not running"),
            };
            if by_title {
                row = row.end(chip("by title", &t));
            }
            if self.app.prefs.app_settings.contains_key(path) {
                row = row.end(chip("Custom", &t));
            }
            if let Some(amount) = self.rate_amount(path, rate, cx) {
                row = row.end(amount);
            }
            rows.push(
                row.end(self.rate_picker(index, path, rate, false, cx))
                    .end(self.application_more(index, path, cx)),
            );
        }
        group(rows, &t)
    }

    fn rate_picker(
        &self,
        index: usize,
        path: &str,
        rate: Option<AppRate>,
        in_dialog: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let open = if in_dialog {
            self.app_dialog_menu == Some(DIALOG_RATE)
        } else {
            self.app_dialog.is_none()
                && self.app_menu.as_ref() == Some(&(path.to_owned(), AppMenu::Rate))
        };
        let toggle = path.to_owned();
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
        let (id, arrow) = if in_dialog {
            ("dialog-rate", format!("dialog-rate-arrow-{path}"))
        } else {
            ("rate", format!("rate-arrow-{path}"))
        };
        let button = super::kit::Lit::new(
            (id, index),
            frame,
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(mode_label(rate))
                .child(super::kit::Chevron::new(arrow, open, 12.)),
        )
        .rest(t.muted_opacity)
        .active(open)
        .on_click(cx.listener(move |panel, _, _, cx| {
            cx.stop_propagation();
            if in_dialog {
                panel.app_dialog_menu =
                    (panel.app_dialog_menu != Some(DIALOG_RATE)).then_some(DIALOG_RATE);
            } else {
                panel.toggle_app_menu(&toggle, AppMenu::Rate);
            }
            cx.notify();
        }));
        let popup = open.then(|| {
            let g = self.app.prefs.generation;
            let modes = [
                None,
                Some(AppRate::Auto(g.max_factor)),
                Some(AppRate::Fixed(g.factor)),
                Some(AppRate::Display),
                Some(AppRate::Fps(g.fps)),
                Some(AppRate::Warp),
            ];
            let mut items = menu(&t).id(("rate-menu", index)).occlude().w(px(200.));
            for (option, wanted) in modes.into_iter().enumerate() {
                let same = wanted.map(|w| discriminant(&w)) == rate.map(|r| discriminant(&r));
                let path = path.to_owned();
                items = items.child(
                    div()
                        .id(("rate-item", index * 8 + option))
                        .h(px(MENU_ITEM_HEIGHT))
                        .px(px(MENU_ITEM_INSET))
                        .flex()
                        .items_center()
                        .justify_between()
                        .rounded(px(10.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .hover(move |style| style.bg(color(t.menu_hover)))
                        .child(mode_label(wanted))
                        .when(same, |item| {
                            item.bg(color(t.menu_hover))
                                .child(Icon::new(Glyph::Check).color(t.accent).size(14.))
                        })
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            // The monitor row under the menu toggles
                            // the monitor itself on click.
                            cx.stop_propagation();
                            panel.app_menu = None;
                            panel.app_dialog_menu = None;
                            if !same {
                                panel.app.set_rate(&path, wanted);
                            }
                            cx.notify();
                        })),
                );
            }
            deferred(pop(items)).with_priority(2)
        });
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(popup)
    }

    fn rate_amount(
        &self,
        path: &str,
        rate: Option<AppRate>,
        cx: &mut Context<Self>,
    ) -> Option<Stepper> {
        let step = |next: Option<AppRate>| {
            next.map(|next| {
                let path = path.to_owned();
                cx.listener(move |panel: &mut Panel, _: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    panel.app.set_rate(&path, Some(next));
                    cx.notify();
                })
            })
        };
        let next = |factor: u32, up| Generation::step_factor(factor, up);
        match rate? {
            AppRate::Auto(max) => Some(
                Stepper::new("app-max-factor", format!("up to x{max}"))
                    .down(step(next(max, false).map(AppRate::Auto)))
                    .up(step(next(max, true).map(AppRate::Auto))),
            ),
            AppRate::Fixed(factor) => Some(
                Stepper::new("app-factor", format!("x{factor}"))
                    .down(step(next(factor, false).map(AppRate::Fixed)))
                    .up(step(next(factor, true).map(AppRate::Fixed))),
            ),
            AppRate::Fps(fps) => Some(
                Stepper::new("app-fps", format!("{fps} fps"))
                    .down(step(
                        Generation::FPS
                            .iter()
                            .rev()
                            .find(|&&f| f < fps)
                            .map(|&f| AppRate::Fps(f)),
                    ))
                    .up(step(
                        Generation::FPS
                            .iter()
                            .find(|&&f| f > fps)
                            .map(|&f| AppRate::Fps(f)),
                    )),
            ),
            _ => None,
        }
    }

    fn application_more(&self, index: usize, path: &str, cx: &mut Context<Self>) -> Button {
        let path = path.to_owned();
        Button::new(("more", index))
            .inset()
            .icon(Glyph::Options)
            .active(self.app_dialog.as_deref() == Some(path.as_str()))
            .on_click(cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                panel.app_menu = None;
                panel.remove_armed = false;
                panel.app_dialog = Some(path.clone());
                cx.notify();
            }))
    }

    fn close_app_dialog(&mut self) {
        self.app_dialog = None;
        self.app_dialog_menu = None;
        self.app_menu = None;
        self.remove_armed = false;
    }

    pub(super) fn app_dialog_view(&self, path: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = theme(cx);
        let g = self.app.prefs.generation;
        let own = self
            .app
            .prefs
            .app_settings
            .get(path)
            .copied()
            .unwrap_or_default();
        let effective = self.app.prefs.generation_for(path);
        let rate = self.app.prefs.rates.get(path).copied();

        let mut rate_row = Row::new("app-rate", "Output rate")
            .hint("How many frames go out: Settings' Output rate, or this application's own.");
        if let Some(amount) = self.rate_amount(path, rate, cx) {
            rate_row = rate_row.end(amount);
        }
        let generation = vec![
            rate_row.end(self.rate_picker(0, path, rate, true, cx)),
            self.own_row(
                "app-quality",
                "Quality",
                "How much GPU time each new frame gets, for this application.",
                (own.quality, g.quality),
                &[
                    (Quality::Fast, "Fast"),
                    (Quality::Normal, "Normal"),
                    (Quality::Maximum, "Maximum"),
                ],
                |own, value| own.quality = value,
                cx,
            ),
            self.own_row(
                "app-scale",
                "Render scale",
                "The size its new frames are made at: lower costs the GPU less, the picture is softer.",
                (own.render_scale, g.render_scale),
                &[(0, "Auto"), (100, "100%"), (75, "75%"), (50, "50%")],
                |own, value| own.render_scale = value,
                cx,
            ),
            self.own_row(
                "app-content",
                "Content",
                "What it shows: Game for the least delay, Video or Anime for an even pace.",
                (own.content, g.content),
                &[
                    (Content::Auto, "Auto"),
                    (Content::Game, "Game"),
                    (Content::Video, "Video"),
                    (Content::Anime, "Anime"),
                ],
                |own, value| own.content = value,
                cx,
            ),
            self.gpu_limit_row(own.gpu_limit.unwrap_or(g.gpu_limit), g.gpu_limit, cx),
        ];
        let mut game = Vec::new();
        if !matches!(effective.content, Content::Video | Content::Anime) {
            game.push(self.own_row(
                "app-crosshair",
                "Protect crosshair",
                "The crosshair is never interpolated: it stays still while the world turns behind it. Its shape is found by itself.",
                (own.protect_crosshair, g.protect_crosshair),
                &[(true, "On"), (false, "Off")],
                |own, value| own.protect_crosshair = value,
                cx,
            ));
            game.push(
                self.own_row(
                    "app-warp",
                    "Camera warp",
                    "The frame turns with the mouse at once, without interpolation's delay.",
                    (own.camera_warp, g.camera_warp),
                    &[(true, "On"), (false, "Off")],
                    |own, value| own.camera_warp = value,
                    cx,
                )
                .badge("Experimental"),
            );
            if effective.camera_warp || effective.warp_only() {
                game.push(self.own_row(
                    "app-fov",
                    "Game field of view",
                    "The game's horizontal field of view, for the camera warp.",
                    (own.warp_fov, g.warp_fov),
                    &[(90, "90°"), (103, "103°"), (106, "106°"), (120, "120°")],
                    |own, value| own.warp_fov = value,
                    cx,
                ));
                if effective.camera_warp && !effective.warp_only() {
                    game.push(self.own_row(
                        "app-mouse-path",
                    "New frames follow the mouse",
                    "Each new frame is drawn from where the mouse had turned the camera at its own moment. Shows below about 40 fps.",
                    (own.mouse_path, g.mouse_path),
                    &[(true, "On"), (false, "Off")],
                        |own, value| own.mouse_path = value,
                        cx,
                    ));
                }
            }
        }
        if matches!(effective.content, Content::Video | Content::Anime) && effective.warp_only() {
            // Warp only needs its field of view whatever the
            // content says, as on the global page.
            game.push(self.own_row(
                "app-fov",
                "Game field of view",
                "The game's horizontal field of view, for the camera warp.",
                (own.warp_fov, g.warp_fov),
                &[(90, "90°"), (103, "103°"), (106, "106°"), (120, "120°")],
                |own, value| own.warp_fov = value,
                cx,
            ));
        }
        let section = |title: &'static str| {
            div()
                .pl(px(17.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(t.muted))
                .child(title)
        };
        let body = div()
            .id("app-dialog-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(DIALOG_INSET))
            .pb(px(DIALOG_INSET))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("Generation"))
            .child(group(generation, &t))
            .when(!game.is_empty(), |body| {
                body.child(div().h(px(8.)))
                    .child(section("Game"))
                    .child(group(game, &t))
            })
            .child(div().h(px(8.)))
            .child(section("Recognition"))
            .child(group([self.match_row(path, cx)], &t));

        let header = div()
            .px(px(DIALOG_INSET))
            .pt(px(DIALOG_INSET))
            .pb(px(16.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(app_icon(path, CONTROL_HEIGHT, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(display_name(path)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(color(t.muted))
                            .child(exe_name(path)),
                    ),
            )
            .child(
                Button::new("app-close")
                    .icon(Glyph::Close)
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.close_app_dialog();
                        cx.notify();
                    })),
            );
        let remove = path.to_owned();
        let footer = div()
            .p(px(DIALOG_INSET))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(color(t.divider))
            .child(
                Button::new("app-remove")
                    .icon(Glyph::Delete)
                    .label(if self.remove_armed {
                        "Click again to remove"
                    } else {
                        "Remove"
                    })
                    .active(self.remove_armed)
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if panel.remove_armed {
                            panel.close_app_dialog();
                            panel.app.remove_application(&remove);
                        } else {
                            panel.remove_armed = true;
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("app-done")
                    .label("Done")
                    .primary()
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.close_app_dialog();
                        cx.notify();
                    })),
            );
        let card = div()
            .id("app-dialog")
            .w(px(600.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .rounded(px(22.))
            .border_1()
            .border_color(color(t.divider))
            .bg(color(t.background))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(body)
            .child(footer)
            .map(|card| super::kit::Appear::new("app-card", card));
        scrim("app-scrim", card, &t).on_mouse_down(
            MouseButton::Left,
            cx.listener(|panel, _, _, cx| {
                panel.close_app_dialog();
                cx.notify();
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn own_row<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        title: &'static str,
        hint: &'static str,
        (own, settings): (Option<T>, T),
        options: &[(T, &'static str)],
        set: fn(&mut AppSettings, Option<T>),
        cx: &mut Context<Self>,
    ) -> Row {
        let t = theme(cx);
        let name = |value: T| {
            options
                .iter()
                .find(|(option, _)| *option == value)
                .map_or("—", |(_, label)| *label)
        };
        let open = self.app_dialog_menu == Some(id);
        let picker = super::settings::dropdown(
            id,
            own.map_or("As in Settings", name).into(),
            open,
            &t,
            cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                panel.app_menu = None;
                panel.app_dialog_menu = (panel.app_dialog_menu != Some(id)).then_some(id);
                cx.notify();
            }),
        );
        let popup = open.then(|| {
            let mut items = menu(&t)
                .id(SharedString::from(format!("{id}-menu")))
                .occlude()
                .w(px(230.));
            let choices = std::iter::once((None, "As in Settings", Some(name(settings)))).chain(
                options
                    .iter()
                    .map(|&(value, label)| (Some(value), label, None)),
            );
            for (index, (value, label, inherited)) in choices.enumerate() {
                items = items.child(choice_item(
                    SharedString::from(format!("{id}-{index}")),
                    label,
                    own == value,
                    inherited.map(SharedString::from),
                    Some(
                        cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                            panel.app_dialog_menu = None;
                            panel.set_own(set, value);
                            cx.notify();
                        }),
                    ),
                    &t,
                ));
            }
            deferred(pop(items)).with_priority(DIALOG_MENU)
        });
        Row::new(id, title).hint(hint).end(
            div()
                .relative()
                .flex_shrink_0()
                .child(picker)
                .children(popup),
        )
    }

    fn gpu_limit_row(&self, limit: u32, settings: u32, cx: &mut Context<Self>) -> Row {
        let step = |next: Option<u32>| {
            next.map(|next| {
                cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                    panel.set_own(
                        |own, value| own.gpu_limit = value,
                        (next != settings).then_some(next),
                    );
                    cx.notify();
                })
            })
        };
        let (down, up) = match limit {
            0 => (Some(90), None),
            90 => (Some(85), Some(0)),
            limit => ((limit > 10).then(|| limit - 5), Some(limit + 5)),
        };
        let label = match limit {
            0 => "Auto".to_owned(),
            limit => format!("{limit}%"),
        };
        Row::new("app-gpu-limit", "GPU limit")
            .hint("The most of the GPU's time frame generation takes, 10 to 90%; the game and the rest of the computer keep the remainder. Fewer frames are generated, and below 36% each takes less work, rather than more time taken.\nAuto: 60% in games, 75% in video, so the game keeps its GPU time.")
            .end(
                Stepper::new("app-gpu-limit-step", label)
                    .down(step(down))
                    .up(step(up)),
            )
    }

    fn set_own<T>(&mut self, set: fn(&mut AppSettings, Option<T>), value: Option<T>) {
        let Some(path) = self.app_dialog.clone() else {
            return;
        };
        let mut own = self
            .app
            .prefs
            .app_settings
            .get(&path)
            .copied()
            .unwrap_or_default();
        set(&mut own, value);
        self.app.set_app_settings(&path, own);
    }

    fn match_row(&self, path: &str, cx: &mut Context<Self>) -> Row {
        let t = theme(cx);
        let rule = self.app.prefs.matching.get(path);
        let by = rule.map(|rule| rule.by).unwrap_or_default();
        let titled =
            rule.is_some_and(|rule| rule.title.is_some()) || self.app.window_of(path).is_some();
        const ID: &str = "app-match";
        let open = self.app_dialog_menu == Some(ID);
        let label = match by {
            MatchBy::Executable => "Executable",
            MatchBy::Title => "Window title",
        };
        let picker = super::settings::dropdown(
            ID,
            label.into(),
            open,
            &t,
            cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                panel.app_dialog_menu = (panel.app_dialog_menu != Some(ID)).then_some(ID);
                cx.notify();
            }),
        );
        let popup = open.then(|| {
            let choice = |which: MatchBy, label: &'static str, hint: Option<&'static str>| {
                let key = path.to_owned();
                let enabled = which == MatchBy::Executable || titled;
                choice_item(
                    SharedString::from(format!("match-{label}")),
                    label,
                    by == which,
                    (!enabled).then_some(hint).flatten().map(SharedString::from),
                    enabled.then(|| {
                        cx.listener(move |panel: &mut Panel, _: &ClickEvent, _, cx| {
                            panel.app_dialog_menu = None;
                            panel.app.set_match(&key, which);
                            cx.notify();
                        })
                    }),
                    &t,
                )
            };
            deferred(pop(menu(&t)
                .id("app-match-menu")
                .occlude()
                .w(px(230.))
                .child(choice(MatchBy::Executable, "Executable", None))
                .child(choice(
                    MatchBy::Title,
                    "Window title",
                    Some("run it first"),
                ))))
            .with_priority(DIALOG_MENU)
        });
        Row::new(ID, "Match by")
            .hint("Executable: any window of a process with this .exe's name, from any folder.\nWindow title: only the window with the title it was added with, for a program with several.")
            .end(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(picker)
                    .children(popup),
            )
    }

    fn toggle_app_menu(&mut self, path: &str, which: AppMenu) {
        let wanted = (path.to_owned(), which);
        self.app_menu = (self.app_menu.as_ref() != Some(&wanted)).then_some(wanted);
    }

    fn pick_applications(&mut self, cx: &mut Context<Self>) {
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |entity, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let _ = entity.update(cx, |panel, cx| {
                for path in paths {
                    let is_exe = path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
                    if is_exe {
                        panel.app.add_application(&path.to_string_lossy(), None);
                    } else {
                        panel.app.source_error =
                            Some(format!("Not an application: {}", path.display()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn monitors(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        if self.app.monitors.is_empty() {
            return empty_state(
                Glyph::Screen,
                "No displays",
                "Windows reports no display to capture.",
                None,
                &t,
            );
        }
        let mut rows = Vec::new();
        for (index, source) in self.app.monitors.iter().enumerate() {
            let target = source.target;
            let mut row = Row::new(("monitor", index), source.label.clone())
                .leading(monitor_glyph(&t))
                .selected(self.app.displays.contains(&target));
            if let Some(session) = self.app.session_for(source) {
                row = row.live(session.status());
            }
            if let Some(key) = &source.monitor_key {
                let key = Preferences::monitor_rate_key(key);
                row = row.active(self.app_menu.as_ref().is_some_and(|(open, _)| *open == key));
                let rate = self.app.prefs.rates.get(&key).copied();
                if let Some(amount) = self.rate_amount(&key, rate, cx) {
                    row = row.end(amount);
                }
                row = row.end(self.rate_picker(index, &key, rate, false, cx));
            }
            rows.push(row.on_click(cx.listener(move |panel, _, _, cx| {
                panel.app.toggle_source(Mode::Monitors, target, "");
                cx.notify();
            })));
        }
        group(rows, &t)
    }
}

fn scrim(id: &'static str, card: impl IntoElement, t: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .bg(gpui::rgba(t.scrim))
        .child(card)
}

const DIALOG_MENU: usize = 2;
const DIALOG_RATE: &str = "app-rate";

const DIALOG_INSET: f32 = 20.;
const DIALOG_ROW_INSET: f32 = (ROW_HEIGHT - CONTROL_HEIGHT) / 2.;

fn pick_mark(picked: bool, t: &Theme) -> Div {
    const SIZE: f32 = 18.;
    let ring = div()
        .size(px(SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .when(picked, |ring| {
            ring.bg(color(t.accent)).child(
                gpui::svg()
                    .path("check.svg")
                    .size(px(12.))
                    .text_color(color(t.on_accent)),
            )
        })
        .when(!picked, |ring| ring.border_2().border_color(color(t.muted)));
    slot(SIZE, ring)
}

fn chip(text: &'static str, t: &Theme) -> Div {
    div()
        .h(px(24.))
        .px(px(10.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded_full()
        .bg(color(t.background))
        .text_size(px(12.))
        .text_color(color(t.muted))
        .child(text)
}

fn monitor_glyph(t: &Theme) -> Div {
    div()
        .size(px(CONTROL_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(Glyph::Screen).color(t.text).size(24.))
}

fn mode_label(rate: Option<AppRate>) -> &'static str {
    match rate {
        None => "As in Settings",
        Some(AppRate::Auto(_)) => "Auto",
        Some(AppRate::Fixed(_)) => "Fixed",
        Some(AppRate::Display) => "Refresh rate",
        Some(AppRate::Fps(_)) => "FPS",
        Some(AppRate::Warp) => "Warp only",
    }
}

fn display_name(path: &str) -> String {
    static NAMES: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> =
        std::sync::Mutex::new(None);
    let mut names = NAMES.lock().unwrap();
    names
        .get_or_insert_with(Default::default)
        .entry(path.to_owned())
        .or_insert_with(|| description(path).unwrap_or_else(|| file_name(path)))
        .clone()
}

fn description(path: &str) -> Option<String> {
    use windows::{
        Win32::Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
        },
        core::{HSTRING, PCWSTR},
    };
    let file = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0_u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()).ok()?;
        let query = |key: &str| -> Option<(*const u8, u32)> {
            let key = HSTRING::from(key);
            let (mut value, mut length) = (std::ptr::null_mut(), 0_u32);
            VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(key.as_ptr()),
                &mut value,
                &mut length,
            )
            .as_bool()
            .then_some((value.cast_const().cast::<u8>(), length))
            .filter(|(value, length)| !value.is_null() && *length > 0)
        };
        let (translation, length) = query(r"\VarFileInfo\Translation")?;
        if length < 4 {
            return None;
        }
        let language = translation.cast::<u16>().read_unaligned();
        let codepage = translation.cast::<u16>().add(1).read_unaligned();
        let (text, length) = query(&format!(
            r"\StringFileInfo\{language:04x}{codepage:04x}\FileDescription"
        ))?;
        let text = std::slice::from_raw_parts(text.cast::<u16>(), length as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

fn file_name(path: &str) -> String {
    let name = Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    match name.strip_suffix(".exe") {
        Some(stem) => stem.to_owned(),
        None => name,
    }
}
