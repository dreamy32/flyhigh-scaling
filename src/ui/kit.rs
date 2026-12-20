use gpui::{
    AnyElement, App, ClickEvent, Component, Corner, Div, ElementId, FontWeight, SharedString,
    Stateful, Window, anchored, div, prelude::*, px, relative,
};

use super::{
    motion,
    theme::{Theme, color, mix, theme},
};

pub(crate) type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

thread_local! {
    /// Whether the last navigation was by keyboard. GPUI has no
    /// focus-visible distinction and a mouse click focuses the control
    /// too, so without this the ring would stay on every clicked
    /// control for mouse users.
    static KEYBOARD_FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Sets the flag, returning whether it changed.
pub(crate) fn set_keyboard_focus(keyboard: bool) -> bool {
    KEYBOARD_FOCUS.with(|flag| flag.replace(keyboard) != keyboard)
}

/// A keyboard tab stop with a visible focus ring. The ring is an accent
/// shadow spread outside the bounds, so showing it never moves the
/// layout; the accent is the strongest ink in both themes, well past
/// any hover fill. GPUI turns Enter/Space on the focused element into
/// its click, so a tabbable control needs no key handler of its own.
pub(crate) fn tabbable(element: Stateful<Div>, t: &Theme) -> Stateful<Div> {
    let element = element.tab_index(0);
    if !KEYBOARD_FOCUS.with(std::cell::Cell::get) {
        return element;
    }
    let ring = color(t.accent);
    element.focus(move |style| {
        style.shadow(vec![gpui::BoxShadow {
            color: ring,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(2.),
        }])
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Glyph {
    Apps,
    Check,
    Close,
    Delete,
    Folder,
    GitHub,
    Heart,
    Help,
    Minus,
    Options,
    Play,
    Plus,
    Power,
    Screen,
    Settings,
    Stop,
    Warning,
    WindowClose,
    WindowMaximize,
    WindowMinimize,
    WindowRestore,
}

impl Glyph {
    fn code(self) -> &'static str {
        match self {
            Self::Apps => "\u{E71D}",
            Self::Check => "\u{E73E}",
            Self::Close => "\u{E711}",
            Self::Delete => "\u{E74D}",
            Self::Folder => "\u{E8B7}",
            Self::GitHub => "",
            Self::Heart => "\u{EB51}",
            Self::Help => "\u{E9CE}",
            Self::Minus => "\u{E738}",
            Self::Options => "",
            Self::Play => "\u{E768}",
            Self::Plus => "\u{E710}",
            Self::Power => "\u{E7E8}",
            Self::Screen => "\u{E7F4}",
            Self::Settings => "\u{E713}",
            Self::Stop => "\u{E71A}",
            Self::Warning => "\u{E7BA}",
            Self::WindowClose => "\u{E8BB}",
            Self::WindowMaximize => "\u{E922}",
            Self::WindowMinimize => "\u{E921}",
            Self::WindowRestore => "\u{E923}",
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Icon {
    glyph: Glyph,
    color: Option<u32>,
    size: f32,
}

#[derive(IntoElement)]
pub(crate) struct Lit {
    id: ElementId,
    frame: Div,
    content: Div,
    rest: f32,
    active: bool,
    on_click: Option<OnClick>,
}

impl Lit {
    pub(crate) fn new(id: impl Into<ElementId>, frame: Div, content: Div) -> Self {
        Self {
            id: id.into(),
            frame,
            content,
            rest: 1.,
            active: false,
            on_click: None,
        }
    }

    pub(crate) fn rest(mut self, rest: f32) -> Self {
        self.rest = rest;
        self
    }

    pub(crate) fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Lit {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let child = |name: &'static str| {
            ElementId::NamedChild(Box::new(self.id.clone()), SharedString::from(name))
        };
        let hover = motion::hover(child("hover"), window, cx);
        let lit = self.active || *hover.read(cx);
        let strength = motion::eased(
            child("strength"),
            if lit { 1. } else { self.rest },
            window,
            cx,
        );
        // Only a clickable Lit is a tab stop: the caption buttons are
        // Lits without a click, and a disabled Button drops its click
        // before it gets here, so neither enters the tab order.
        let clickable = self.on_click.is_some();
        let frame = self
            .frame
            .id(self.id)
            .on_hover(motion::report(&hover))
            .child(self.content.opacity(strength));
        let frame = if clickable {
            tabbable(frame, &theme(cx))
        } else {
            frame
        };
        frame.when_some(self.on_click, |frame, handler| {
            frame.on_click(move |event, window, cx| handler(event, window, cx))
        })
    }
}

impl Icon {
    pub(crate) fn new(glyph: Glyph) -> Self {
        Self {
            glyph,
            color: None,
            size: 16.,
        }
    }

    pub(crate) fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }

    pub(crate) fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tint = color(self.color.unwrap_or(theme(cx).text));
        let drawn = match self.glyph {
            Glyph::GitHub => Some("github.svg"),
            Glyph::Options => Some("options.svg"),
            _ => None,
        };
        if let Some(path) = drawn {
            return gpui::svg()
                .path(path)
                .size(px(self.size))
                .flex_shrink_0()
                .text_color(tint)
                .into_any_element();
        }
        div()
            .flex_shrink_0()
            .size(px(self.size))
            .flex()
            .items_center()
            .justify_center()
            .line_height(px(self.size))
            .font_family("Segoe Fluent Icons")
            .text_size(px(self.size))
            .text_color(tint)
            .child(self.glyph.code())
            .into_any_element()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Ghost,
}

#[derive(IntoElement)]
pub(crate) struct Button {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<Glyph>,
    kind: ButtonKind,
    disabled: bool,
    active: bool,
    inset: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            icon: None,
            kind: ButtonKind::Ghost,
            disabled: false,
            active: false,
            inset: false,
            on_click: None,
        }
    }

    pub(crate) fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    pub(crate) fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub(crate) fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub(crate) fn icon(mut self, glyph: Glyph) -> Self {
        self.icon = Some(glyph);
        self
    }

    pub(crate) fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let icon_only = self.label.is_none();
        let ghost = self.kind == ButtonKind::Ghost;
        let (fill, open, ink) = match self.kind {
            ButtonKind::Primary => (t.accent, t.accent_hover, t.on_accent),
            ButtonKind::Ghost if self.inset => (t.background, t.control, t.text),
            ButtonKind::Ghost => (t.control, t.control_hover, t.text),
        };
        let fill = if self.active { open } else { fill };
        let rest = match self.kind {
            _ if self.active => 1.,
            ButtonKind::Ghost => t.muted_opacity,
            ButtonKind::Primary => 0.8,
        };
        let enabled = !self.disabled;
        let content = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when_some(self.icon, |content, glyph| {
                content.child(
                    Icon::new(glyph)
                        .color(ink)
                        .size(if icon_only { 16. } else { 14. }),
                )
            })
            .when_some(self.label, |content, label| content.child(label));
        let frame = div()
            .h(px(CONTROL_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .when(icon_only, |button| {
                button.w(px(CONTROL_HEIGHT)).rounded(px(10.))
            })
            .when(!icon_only, |button| button.px(px(16.)).rounded_full())
            .text_size(px(14.))
            .font_weight(if ghost {
                FontWeight::MEDIUM
            } else {
                FontWeight::SEMIBOLD
            })
            .text_color(color(ink))
            .bg(color(fill))
            .when(!enabled, |button| button.opacity(0.4))
            .when(enabled, |button| button.cursor_pointer());
        let button = Lit::new(self.id, frame, content)
            .rest(if enabled { rest } else { 1. })
            .active(self.active);
        match self.on_click.filter(|_| enabled) {
            Some(handler) => button.on_click(move |event, window, cx| handler(event, window, cx)),
            None => button,
        }
    }
}

#[derive(IntoElement)]
pub(crate) struct Switch {
    on: bool,
}

impl Switch {
    pub(crate) fn new(on: bool) -> Self {
        Self { on }
    }
}

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let on = motion::eased(
            ElementId::Name("switch".into()),
            if self.on { 1. } else { 0. },
            window,
            cx,
        );
        let track = div()
            .flex_shrink_0()
            .w(px(42.))
            .h(px(SWITCH_HEIGHT))
            .p(px(3.))
            .flex()
            .items_center()
            .rounded_full()
            .bg(color(mix(t.background, t.accent, on)))
            .child(
                div()
                    .ml(px(18. * on))
                    .size(px(18.))
                    .rounded_full()
                    .bg(color(mix(t.muted, t.on_accent, on))),
            );
        slot(SWITCH_HEIGHT, track)
    }
}

#[derive(IntoElement)]
pub(crate) struct Row {
    id: ElementId,
    leading: Option<AnyElement>,
    title: SharedString,
    meta: Option<(SharedString, bool)>,
    selected: bool,
    dimmed: bool,
    end: Vec<AnyElement>,
    on_click: Option<OnClick>,
    active: bool,
    badge: Option<SharedString>,
    hint: Option<SharedString>,
}

impl Row {
    pub(crate) fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            leading: None,
            title: title.into(),
            meta: None,
            selected: false,
            dimmed: false,
            end: Vec::new(),
            on_click: None,
            hint: None,
            active: false,
            badge: None,
        }
    }

    pub(crate) fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    pub(crate) fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub(crate) fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub(crate) fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub(crate) fn meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some((meta.into(), false));
        self
    }

    pub(crate) fn live(mut self, meta: impl Into<SharedString>) -> Self {
        self.meta = Some((meta.into(), true));
        self
    }

    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub(crate) fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }

    pub(crate) fn end(mut self, element: impl IntoElement) -> Self {
        self.end.push(element.into_any_element());
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Row {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let child = |name: &'static str| {
            ElementId::NamedChild(Box::new(self.id.clone()), SharedString::from(name))
        };
        let clickable = self.on_click.is_some();
        let hover = motion::hover(child("hover"), window, cx);
        let lit = clickable && (self.active || *hover.read(cx));
        let strength = motion::eased(child("lit"), if lit { 1. } else { 0. }, window, cx);
        let tile = gpui::Hsla {
            a: strength,
            ..color(t.hover)
        };
        let row = div()
            .id(self.id.clone())
            .on_hover(motion::report(&hover))
            .w_full()
            .min_w_0()
            .h(px(ROW_HEIGHT))
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(ROW_RADIUS))
            .when(clickable, |row| row.cursor_pointer().bg(tile))
            .children(self.leading)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(if self.dimmed { t.muted } else { t.text }))
                                    .child(self.title),
                            )
                            .when_some(self.hint, |title, hint| {
                                // The padding makes the 13px glyph a 25px
                                // target. It is a tab stop too, though
                                // GPUI shows tooltips on hover only, so
                                // the hint itself stays mouse-only.
                                title.child(tabbable(
                                    div()
                                        .id("hint")
                                        // Reading the hint must not toggle
                                        // the row's setting.
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .p(px(6.))
                                        .rounded_full()
                                        .child(Icon::new(Glyph::Help).color(t.text).size(13.))
                                        .tooltip(move |_, cx| {
                                            let hint = hint.clone();
                                            cx.new(|_| Hint(hint)).into()
                                        }),
                                    &t,
                                ))
                            })
                            .when_some(self.badge, |title, badge| {
                                title.child(
                                    div()
                                        .flex_shrink_0()
                                        .h(px(20.))
                                        .px(px(8.))
                                        .flex()
                                        .items_center()
                                        .rounded_full()
                                        .bg(color(t.control))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(color(t.muted))
                                        .child(badge),
                                )
                            }),
                    )
                    .when_some(self.meta, |line, (meta, live)| {
                        let whole = meta.contains('\n').then(|| meta.clone());
                        let shown = match &whole {
                            Some(text) => SharedString::from(one_line(text)),
                            None => meta,
                        };
                        line.child(
                            div()
                                .id("meta")
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(color(if live { t.accent } else { t.muted }))
                                .child(shown)
                                .when_some(whole, |meta, whole| {
                                    meta.tooltip(move |_, cx| {
                                        let whole = whole.clone();
                                        cx.new(|_| Hint(whole)).into()
                                    })
                                }),
                        )
                    }),
            )
            .children(self.end)
            .when(self.selected, |row| {
                row.child(end_glyph(Glyph::Check, t.accent))
            })
            .when_some(self.on_click, |row, handler| {
                row.on_click(move |event, window, cx| handler(event, window, cx))
            });
        if clickable {
            tabbable(row, &t).into_any_element()
        } else {
            row.into_any_element()
        }
    }
}

fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "Caused by:")
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) struct Hint(SharedString);

impl Render for Hint {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let line = |text: &str| {
            let named = text
                .split_once(": ")
                .filter(|(name, _)| name.len() <= 16 && !name.contains('.'));
            match named {
                Some((name, rest)) => div()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(div().text_color(color(t.muted)).child(rest.to_owned())),
                None => div().child(text.to_owned()),
            }
        };
        let wraps = self.0.split('\n').any(|line| line.chars().count() > 40);
        div()
            .when(wraps, |card| card.w(px(300.)))
            .px(px(12.))
            .py(px(9.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(12.))
            .border_1()
            .border_color(color(t.divider))
            .bg(color(t.menu))
            .font_family(super::theme::BODY)
            .text_size(px(12.5))
            .line_height(px(17.))
            .text_color(color(t.text))
            .children(self.0.split('\n').map(line))
    }
}

const CARD_RADIUS: f32 = 20.;
const ROW_RADIUS: f32 = 14.;

pub(crate) const CONTROL_HEIGHT: f32 = 34.;
const OPTION_HEIGHT: f32 = CONTROL_HEIGHT - 4.;
pub(crate) const PAGE_INSET: f32 = 48.;
const PAGE_TOP: f32 = 14.;
const ROW_INSET: f32 = 10.;
pub(crate) const ROW_HEIGHT: f32 = CONTROL_HEIGHT + 2. * ROW_INSET;
const CARD_PADDING: f32 = 6.;
const SWITCH_HEIGHT: f32 = 24.;
const KEY_HEIGHT: f32 = 26.;
const GLYPH_SIZE: f32 = 14.;

pub(crate) fn slot(height: f32, child: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .h(px(CONTROL_HEIGHT))
        .px(px((CONTROL_HEIGHT - height) / 2.))
        .flex()
        .items_center()
        .child(child)
}

pub(crate) fn end_glyph(glyph: Glyph, ink: u32) -> Div {
    slot(GLYPH_SIZE, Icon::new(glyph).color(ink).size(GLYPH_SIZE))
}

pub(crate) fn group(rows: impl IntoIterator<Item = Row>, t: &Theme) -> Div {
    card(t)
        .flex_col()
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .when(index > 0, |line| {
                    line.child(div().mx(px(ROW_INSET)).h(px(1.)).bg(color(t.divider)))
                })
                .child(row)
        }))
}

fn card(t: &Theme) -> Div {
    div()
        .flex()
        .min_w_0()
        .p(px(CARD_PADDING))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(color(t.divider))
        .bg(color(t.card))
}

pub(crate) fn meters(meters: impl IntoIterator<Item = Div>, t: &Theme) -> Div {
    div()
        .flex()
        .min_w_0()
        .px(px(CARD_PADDING))
        .children(meters.into_iter().enumerate().flat_map(|(index, meter)| {
            let line = (index > 0).then(|| {
                div()
                    .flex_shrink_0()
                    .w(px(1.))
                    .my(px(ROW_INSET))
                    .bg(color(t.divider))
            });
            line.into_iter()
                .chain([meter.flex_1().flex_basis(px(0.))])
                .map(IntoElement::into_any_element)
        }))
}

pub(crate) fn under_meters(child: impl IntoElement) -> Div {
    div().px(px(CARD_PADDING + ROW_INSET - 4.)).child(child)
}

pub(crate) fn meter(
    id: impl Into<ElementId>,
    row: Row,
    shares: impl IntoIterator<Item = (f32, u32)>,
    legend: Vec<LegendLine>,
    t: &Theme,
) -> Div {
    let mut reach = 0.0_f32;
    let layers: Vec<(f32, u32)> = shares
        .into_iter()
        .filter(|(share, _)| *share > 0.0)
        .map(|(share, fill)| {
            reach = (reach + share).min(1.0);
            (reach, fill)
        })
        .collect();
    let bar = div()
        .relative()
        .h(px(6.))
        .rounded_full()
        .bg(color(t.control_hover))
        .children(layers.into_iter().rev().map(|(reach, fill)| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(relative(reach))
                .min_w(px(6.))
                .rounded_full()
                .bg(color(fill))
        }));
    div().flex().flex_col().min_w_0().child(row).child(
        div()
            .id(id.into())
            .px(px(ROW_INSET))
            .pt(px(2.))
            .pb(px(ROW_INSET))
            .child(bar)
            .when(!legend.is_empty(), |strip| {
                strip.tooltip(move |_, cx| {
                    let legend = legend.clone();
                    cx.new(|_| Legend(legend)).into()
                })
            }),
    )
}

pub(crate) type LegendLine = (Option<u32>, SharedString, SharedString);

pub(crate) struct Legend(Vec<LegendLine>);

impl Render for Legend {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .min_w(px(190.))
            .px(px(12.))
            .py(px(9.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(12.))
            .border_1()
            .border_color(color(t.divider))
            .bg(color(t.menu))
            .font_family(super::theme::BODY)
            .text_size(px(12.5))
            .line_height(px(17.))
            .text_color(color(t.text))
            .children(self.0.iter().map(|(fill, name, amount)| {
                let dot = div().size(px(8.)).rounded_full();
                let dot = match fill {
                    Some(fill) => dot.bg(color(*fill)),
                    None => dot.border_1().border_color(color(t.muted)),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot)
                    .child(div().flex_1().child(name.clone()))
                    .child(
                        div()
                            .pl(px(16.))
                            .text_color(color(t.muted))
                            .child(amount.clone()),
                    )
            }))
    }
}

#[derive(IntoElement)]
pub(crate) struct Segmented {
    options: Vec<(ElementId, SharedString, bool, OnClick)>,
    inset: bool,
    compact: bool,
}

impl Segmented {
    pub(crate) fn new() -> Self {
        Self {
            options: Vec::new(),
            inset: false,
            compact: false,
        }
    }

    pub(crate) fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// Narrower pills: seven settings tabs plus Reset must fit the
    /// minimum window width.
    pub(crate) fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub(crate) fn option(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.options
            .push((id.into(), label.into(), selected, Box::new(handler)));
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let inset = self.inset;
        let pad = if self.compact { 7. } else { 14. };
        let (well, chosen, on_chosen) = if inset {
            (t.background, t.accent, t.on_accent)
        } else {
            (t.control, t.raised, t.text)
        };
        div()
            .flex()
            .flex_shrink_0()
            .p(px(2.))
            .rounded_full()
            .bg(color(well))
            .children(
                self.options
                    .into_iter()
                    .map(|(id, label, selected, handler)| {
                        let frame = div()
                            .h(px(OPTION_HEIGHT))
                            .px(px(pad))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(if selected { on_chosen } else { t.text }))
                            .cursor_pointer()
                            .when(selected, |option| option.bg(color(chosen)));
                        Lit::new(id, frame, div().child(label))
                            .rest(if selected { 1. } else { t.muted_opacity })
                            .on_click(move |event, window, cx| handler(event, window, cx))
                    }),
            )
    }
}

#[derive(IntoElement)]
pub(crate) struct Stepper {
    id: &'static str,
    value: SharedString,
    down: Option<OnClick>,
    up: Option<OnClick>,
}

impl Stepper {
    pub(crate) fn new(id: &'static str, value: impl Into<SharedString>) -> Self {
        Self {
            id,
            value: value.into(),
            down: None,
            up: None,
        }
    }

    pub(crate) fn down(
        mut self,
        handler: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    ) -> Self {
        self.down = handler.map(|handler| Box::new(handler) as OnClick);
        self
    }

    pub(crate) fn up(
        mut self,
        handler: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    ) -> Self {
        self.up = handler.map(|handler| Box::new(handler) as OnClick);
        self
    }
}

const DIGIT_WIDTH: f32 = 8.5;

pub(crate) fn steady_digits(value: &str) -> Div {
    let mut line = div().flex().items_center();
    let mut text = String::new();
    for character in value.chars() {
        if character.is_ascii_digit() {
            if !text.is_empty() {
                line = line.child(div().whitespace_nowrap().child(std::mem::take(&mut text)));
            }
            line = line.child(
                div()
                    .w(px(DIGIT_WIDTH))
                    .flex()
                    .justify_center()
                    .child(character.to_string()),
            );
        } else {
            text.push(character);
        }
    }
    if !text.is_empty() {
        line = line.child(div().whitespace_nowrap().child(text));
    }
    line
}

pub(crate) const GPU_LIMIT_HINT: &str = "The most of the GPU's time frame generation takes, 10 to 90%; the game and the rest of the computer keep the remainder. Fewer frames are generated, and below 36% each takes less work, rather than more time taken.\nAuto: 60% in games, 75% in video, so the game keeps its GPU time.";

/// The GPU limit stepper's stops, shared by the global row and the
/// per-application one. Auto (0) sits above 90: stepping up from 90
/// returns to Auto, and down from Auto lands on 90.
pub(crate) fn gpu_limit_steps(limit: u32) -> (Option<u32>, Option<u32>) {
    match limit {
        0 => (Some(90), None),
        90 => (Some(85), Some(0)),
        limit => ((limit > 10).then(|| limit - 5), Some(limit + 5)),
    }
}

pub(crate) fn gpu_limit_label(limit: u32) -> String {
    match limit {
        0 => "Auto".to_owned(),
        limit => format!("{limit}%"),
    }
}

impl RenderOnce for Stepper {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let side = |index: usize, glyph: Glyph, handler: Option<OnClick>| {
            let enabled = handler.is_some();
            let frame = div()
                .size(px(OPTION_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .when(!enabled, |button| button.opacity(0.3))
                .when(enabled, |button| button.cursor_pointer());
            let side = Lit::new(
                (self.id, index),
                frame,
                div().child(Icon::new(glyph).color(t.text).size(12.)),
            )
            .rest(if enabled { t.muted_opacity } else { 1. });
            match handler {
                Some(handler) => side.on_click(move |event, window, cx| handler(event, window, cx)),
                None => side,
            }
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .p(px(2.))
            .rounded_full()
            .bg(color(t.background))
            .child(side(0, Glyph::Minus, self.down))
            .child(
                div()
                    .min_w(px(56.))
                    .flex()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(steady_digits(&self.value)),
            )
            .child(side(1, Glyph::Plus, self.up))
    }
}

#[derive(IntoElement)]
pub(crate) struct MenuItem {
    id: ElementId,
    glyph: Glyph,
    label: SharedString,
    on_click: OnClick,
}

impl MenuItem {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        glyph: Glyph,
        label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            glyph,
            label: label.into(),
            on_click: Box::new(handler),
        }
    }
}

impl RenderOnce for MenuItem {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let ink = t.text;
        let handler = self.on_click;
        tabbable(
            div()
                .id(self.id)
                .h(px(MENU_ITEM_HEIGHT))
                .px(px(MENU_ITEM_INSET))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(10.))
                .cursor_pointer()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(ink))
                .hover(move |style| style.bg(color(t.menu_hover)))
                .child(Icon::new(self.glyph).color(ink).size(14.))
                .child(div().flex_1().min_w_0().truncate().child(self.label))
                .on_click(move |event, window, cx| handler(event, window, cx)),
            &t,
        )
    }
}

pub(crate) const MENU_ITEM_INSET: f32 = 12.;
pub(crate) const MENU_ITEM_HEIGHT: f32 = GLYPH_SIZE + 2. * MENU_ITEM_INSET;

pub(crate) fn menu_label(text: impl Into<SharedString>, t: &Theme) -> Div {
    div()
        .px(px(12.))
        .pt(px(6.))
        .pb(px(4.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(t.muted))
        .child(text.into())
}

pub(crate) fn choice_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    current: bool,
    hint: Option<SharedString>,
    handler: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    t: &Theme,
) -> impl IntoElement {
    let enabled = handler.is_some();
    let t = *t;
    let item = div()
        .id(id.into())
        .h(px(MENU_ITEM_HEIGHT))
        .px(px(MENU_ITEM_INSET))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(10.))
        .text_size(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(if enabled { t.text } else { t.muted }))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .children(hint.map(|hint| {
            div()
                .flex_shrink_0()
                .max_w(px(160.))
                .truncate()
                .text_size(px(13.))
                .text_color(color(t.muted))
                .child(hint)
        }))
        .when(current, |item| {
            item.bg(color(t.menu_hover))
                .child(Icon::new(Glyph::Check).color(t.text).size(14.))
        })
        .when_some(handler, |item, handler| {
            item.cursor_pointer()
                .hover(move |style| style.bg(color(t.menu_hover)))
                .on_click(move |event, window, cx| handler(event, window, cx))
        });
    // A disabled choice (no handler) is not a tab stop.
    if enabled {
        tabbable(item, &t).into_any_element()
    } else {
        item.into_any_element()
    }
}

pub(crate) fn menu_divider(t: &Theme) -> Div {
    div()
        .my(px(6.))
        .mx(px(12.))
        .h(px(1.))
        .bg(color(t.menu_hover))
}

pub(crate) fn pop(menu: Stateful<Div>) -> Appear<Stateful<Div>> {
    Appear::new("pop", menu)
}

pub(crate) fn within_window(menu: Stateful<Div>) -> Div {
    div().absolute().top(px(MENU_TOP)).right_0().child(
        anchored()
            .anchor(Corner::TopRight)
            .snap_to_window_with_margin(px(8.))
            .child(pop(menu.relative().top_0())),
    )
}

pub(crate) struct Appear<E> {
    id: ElementId,
    element: E,
}

impl<E: Styled + IntoElement + 'static> Appear<E> {
    pub(crate) fn new(id: impl Into<ElementId>, element: E) -> Self {
        Self {
            id: id.into(),
            element,
        }
    }
}

impl<E: Styled + IntoElement + 'static> RenderOnce for Appear<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let shown = motion::appear(self.id, window, cx);
        self.element.opacity(shown)
    }
}

impl<E: Styled + IntoElement + 'static> IntoElement for Appear<E> {
    type Element = Component<Self>;

    fn into_element(self) -> Self::Element {
        Component::new(self)
    }
}

const MENU_TOP: f32 = 40.;

pub(crate) fn menu(t: &Theme) -> Div {
    div()
        .absolute()
        .top(px(MENU_TOP))
        .right_0()
        .w(px(200.))
        .p(px(6.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .rounded(px(16.))
        .border_1()
        .border_color(color(t.divider))
        .bg(color(t.menu))
}

pub(crate) fn page() -> Div {
    div()
        .w_full()
        .px(px(PAGE_INSET))
        .pt(px(PAGE_TOP))
        .pb(px(32.))
        .flex()
        .flex_col()
        .gap(px(28.))
}

#[derive(IntoElement)]
pub(crate) struct Chevron {
    key: SharedString,
    open: bool,
    size: f32,
}

impl Chevron {
    pub(crate) fn new(key: impl Into<SharedString>, open: bool, size: f32) -> Self {
        Self {
            key: key.into(),
            open,
            size,
        }
    }
}

impl RenderOnce for Chevron {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = theme(cx);
        let turn = motion::eased_by(&self.key, if self.open { 1. } else { 0. }, window, cx);
        gpui::svg()
            .path("chevron.svg")
            .size(px(self.size))
            .flex_shrink_0()
            .text_color(color(t.text))
            .with_transformation(gpui::Transformation::rotate(gpui::radians(
                turn * std::f32::consts::PI,
            )))
    }
}

pub(crate) fn disclosure(
    id: &'static str,
    label: impl Into<SharedString>,
    open: bool,
    t: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Lit {
    let arrow = format!("{id}-arrow");
    Lit::new(
        id,
        div()
            .h(px(CONTROL_HEIGHT))
            .pl(px(1. + CARD_PADDING + ROW_INSET))
            .flex()
            .items_center()
            // No fill of its own; the radius only shapes the focus ring.
            .rounded(px(10.))
            .cursor_pointer(),
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(label.into())
            .child(Chevron::new(arrow, open, 13.)),
    )
    .rest(if open { 1. } else { t.muted_opacity })
    .on_click(on_click)
}

pub(crate) fn stack() -> Div {
    div().flex().flex_col().gap(px(10.))
}

pub(crate) fn empty_state(
    glyph: Glyph,
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    action: Option<AnyElement>,
    t: &Theme,
) -> Div {
    div()
        .w_full()
        .min_h(px(240.))
        .px(px(24.))
        .py(px(36.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(color(t.divider))
        .bg(color(t.card))
        .child(
            div()
                .size(px(56.))
                .mb(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(color(t.control))
                .child(Icon::new(glyph).color(t.muted).size(24.)),
        )
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_size(px(13.))
                .text_color(color(t.muted))
                .text_center()
                .child(text.into()),
        )
        .children(action.map(|action| div().mt(px(8.)).child(action)))
}

pub(crate) fn muted(text: impl Into<SharedString>, t: &Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(13.))
        .text_color(color(t.muted))
        .child(text.into())
}

pub(crate) fn notice(text: impl Into<SharedString>, t: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px(px(4.))
        .text_size(px(13.))
        .text_color(color(t.error))
        .child(Icon::new(Glyph::Warning).color(t.error).size(14.))
        .child(div().min_w_0().child(text.into()))
}

pub(crate) fn keys(names: impl IntoIterator<Item = impl Into<SharedString>>, t: &Theme) -> Div {
    let caps = div()
        .flex()
        .flex_shrink_0()
        .gap_1()
        .children(names.into_iter().map(|name| {
            div()
                .h(px(KEY_HEIGHT))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(color(t.background))
                .border_1()
                .border_color(color(t.divider))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(t.muted))
                .child(name.into())
        }));
    slot(KEY_HEIGHT, caps)
}
