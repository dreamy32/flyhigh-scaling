use std::time::Duration;

use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div, prelude::*, px};

use super::{
    Panel,
    icons::app_icon,
    kit::{Appear, Button, CONTROL_HEIGHT, Glyph, Icon, ROW_HEIGHT},
    sources::{DIALOG_INSET, DIALOG_ROW_INSET, scrim},
    theme::{color, theme},
};
use crate::{
    capture::exe_name,
    present::cover::{Program, ignore},
};

const TIME_TO_CLOSE: Duration = Duration::from_millis(2500);
const LONGEST_NAME: usize = 28;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Step {
    Asked,
    Stayed,
    Ending,
}

fn summary(programs: &[Program]) -> String {
    match programs {
        [program] if program.name.chars().count() <= LONGEST_NAME => {
            format!("Extra delay: {}", program.name)
        }
        [program] => {
            let start: String = program.name.chars().take(LONGEST_NAME - 1).collect();
            format!("Extra delay: {}…", start.trim_end())
        }
        programs => format!("Extra delay: {} programs", programs.len()),
    }
}

impl Panel {
    pub(super) fn cover_warning(
        &self,
        programs: &[Program],
        dialog: bool,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if programs.is_empty() {
            return None;
        }
        let t = theme(cx);
        let ink = if dialog {
            t.dimmed(t.warning)
        } else {
            t.warning
        };
        let label = div()
            .id("covered")
            .flex_shrink_0()
            .h(px(CONTROL_HEIGHT))
            .mr(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(ink))
            .child(Icon::new(Glyph::Warning).color(ink).size(14.))
            .child(summary(programs));
        Some(if dialog {
            label
        } else {
            label
                .opacity(0.85)
                .hover(|style| style.opacity(1.))
                .cursor_pointer()
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.close_menus();
                    panel.cover_steps.clear();
                    panel.cover_dialog = true;
                    cx.notify();
                }))
        })
    }

    fn close_program(&mut self, program: Program, cx: &mut Context<Self>) {
        let key = program.key();
        let end = self.cover_steps.get(&key) == Some(&Step::Stayed);
        let step = if end { Step::Ending } else { Step::Asked };
        self.cover_steps.insert(key.clone(), step);
        let clock = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            if end {
                let program = program.clone();
                clock.spawn(async move { program.end() }).await;
                clock.timer(Duration::from_millis(500)).await;
            } else {
                program.ask_to_close();
                clock.timer(TIME_TO_CLOSE).await;
            }
            let _ = entity.update(cx, |panel, cx| {
                panel.cover_steps.insert(key, Step::Stayed);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cover_dialog_view(
        &self,
        programs: &[Program],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let rows: Vec<Div> = programs
            .iter()
            .enumerate()
            .map(|(index, program)| {
                let step = self.cover_steps.get(&program.key()).copied();
                let note = match step {
                    None => program.path.as_deref().map(exe_name).unwrap_or_default(),
                    Some(Step::Asked | Step::Ending) => "Closing…".into(),
                    Some(Step::Stayed) => "Unsaved work may be lost".into(),
                };
                let icon = match &program.path {
                    Some(path) => app_icon(path, CONTROL_HEIGHT, cx),
                    None => div().size(px(CONTROL_HEIGHT)).into_any_element(),
                };
                let (leave, close) = (program.clone(), program.clone());
                div()
                    .h(px(ROW_HEIGHT))
                    .px(px(DIALOG_ROW_INSET))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_shrink_0().child(icon))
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(program.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(color(t.muted))
                                    .child(note),
                            ),
                    )
                    .child(
                        Button::new(("cover-ignore", index))
                            .inset()
                            .label("Ignore")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                ignore(&leave);
                                cx.notify();
                            })),
                    )
                    .when(program.closable(), |row| {
                        row.child(
                            Button::new(("cover-close", index))
                                .label(match step {
                                    Some(Step::Stayed | Step::Ending) => "End process",
                                    _ => "Close",
                                })
                                .primary()
                                .disabled(matches!(step, Some(Step::Asked | Step::Ending)))
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    panel.close_program(close.clone(), cx);
                                })),
                        )
                    })
            })
            .collect();
        let card = div()
            .id("cover-dialog")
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
                            .child("Adding delay"),
                    )
                    .child(
                        Button::new("cover-dialog-close")
                            .inset()
                            .icon(Glyph::Close)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.cover_dialog = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("cover-programs")
                    .flex_1()
                    .min_h_0()
                    .px(px(DIALOG_INSET - DIALOG_ROW_INSET))
                    .pb(px(DIALOG_INSET - DIALOG_ROW_INSET))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows),
            )
            .map(|card| Appear::new("cover-card", card));
        scrim("cover-scrim", card, &t).on_mouse_down(
            MouseButton::Left,
            cx.listener(|panel, _, _, cx| {
                panel.cover_dialog = false;
                cx.notify();
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_bar_stays_short() {
        let program = |name: &str| Program {
            name: name.into(),
            path: None,
            process: 1,
            windows: Vec::new(),
        };
        assert_eq!(
            summary(&[program("FPSRunner (Razer)")]),
            "Extra delay: FPSRunner (Razer)"
        );
        assert_eq!(
            summary(&[program("A"), program("B")]),
            "Extra delay: 2 programs"
        );
        let long = summary(&[program(&"n".repeat(90))]);
        assert!(long.ends_with('…') && long.chars().count() <= 13 + LONGEST_NAME);
    }
}
