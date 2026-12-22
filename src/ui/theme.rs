use std::borrow::Cow;

use gpui::{App, Global, Hsla, Window, WindowAppearance, rgb};

use crate::preferences::Appearance;

pub(crate) const BODY: &str = "Lexend";

pub(crate) fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lexend-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lexend-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lexend-SemiBold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../assets/fonts/Lexend-Bold.ttf").as_slice()),
    ])
}

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub strip: u32,
    pub background: u32,
    pub card: u32,
    pub hover: u32,
    pub divider: u32,
    pub control: u32,
    pub control_hover: u32,
    pub menu: u32,
    pub menu_hover: u32,
    pub text: u32,
    pub muted: u32,
    pub muted_opacity: f32,
    pub raised: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub on_accent: u32,
    pub error: u32,
    pub warning: u32,
    pub mark: u32,
    pub scrim: u32,
}

impl Global for Theme {}

impl Theme {
    pub(crate) fn resolve(appearance: Appearance, window: &Window) -> Self {
        let dark = match appearance {
            Appearance::Light => false,
            Appearance::Dark => true,
            Appearance::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        if dark {
            Self {
                strip: 0x0b0c10,
                background: 0x0b0c10,
                card: 0x12131a,
                hover: 0x2a2b31,
                divider: 0x1e1f25,
                control: 0x1c1d21,
                control_hover: 0x28292d,
                menu: 0x181a24,
                menu_hover: 0x30313a,
                text: 0xffffff,
                muted: 0x919293,
                muted_opacity: 0.55,
                raised: 0x2e2f35,
                accent: 0xffffff,
                accent_hover: 0xdcdde0,
                on_accent: 0x0b0c10,
                error: 0xffffff,
                warning: 0xffc53d,
                mark: 0xffffff,
                scrim: 0x000000b8,
            }
        } else {
            Self {
                strip: 0xf4f5f7,
                background: 0xf4f5f7,
                card: 0xffffff,
                hover: 0xebebec,
                divider: 0xe7e7e9,
                control: 0xe2e3e5,
                control_hover: 0xd2d3d5,
                menu: 0xffffff,
                menu_hover: 0xebebec,
                text: 0x0b0c10,
                muted: 0x5f6063,
                muted_opacity: 0.64,
                raised: 0xffffff,
                accent: 0x0b0c10,
                accent_hover: 0x2a2b31,
                on_accent: 0xffffff,
                error: 0x0b0c10,
                warning: 0x8f5a00,
                mark: 0x8a92a3,
                scrim: 0x0b0c1066,
            }
        }
    }

    pub(crate) fn sync(appearance: Appearance, window: &Window, cx: &mut App) {
        cx.set_global(Self::resolve(appearance, window));
    }

    pub(crate) fn dimmed(&self, rgb: u32) -> u32 {
        mix(rgb, self.scrim >> 8, (self.scrim & 0xff) as f32 / 255.)
    }

    pub(crate) fn bar(&self, dialog: bool) -> u32 {
        if dialog {
            self.dimmed(self.strip)
        } else {
            self.strip
        }
    }

    pub(crate) fn bar_mark(&self, dialog: bool) -> u32 {
        if dialog { 0xffffff } else { self.mark }
    }
}

pub(crate) fn mix(a: u32, b: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let (from, to) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((from + (to - from) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(crate) fn theme(cx: &App) -> Theme {
    *cx.global::<Theme>()
}

pub(crate) fn color(value: u32) -> Hsla {
    rgb(value).into()
}
