use gpui::{Context, Div, SharedString, prelude::*};

use super::{
    Panel,
    kit::{Button, Glyph, Row, disclosure, group, muted, stack},
    theme::theme,
};

pub(super) const REPOSITORY: &str = "https://github.com/getflyhigh/FlyHigh-Scaling";
const KOFI: &str = "https://ko-fi.com/monzikxd";

const COMPONENTS: &[(&str, &str, &str)] = &[
    (
        "FlyHigh",
        "Apache-2.0",
        "https://github.com/getflyhigh/flyhigh-engine",
    ),
    (
        "FlyHigh model weights",
        "CC BY-NC 4.0",
        "https://github.com/getflyhigh/flyhigh-engine/blob/main/models/WEIGHTS_LICENSE.md",
    ),
    (
        "DirectX Shader Compiler",
        "NCSA and Microsoft's DXIL license",
        "https://github.com/microsoft/DirectXShaderCompiler",
    ),
    (
        "gpui",
        "Apache-2.0",
        "https://github.com/zed-industries/zed",
    ),
    (
        "windows",
        "MIT or Apache-2.0",
        "https://github.com/microsoft/windows-rs",
    ),
    (
        "windows-capture",
        "MIT",
        "https://github.com/NiiightmareXD/windows-capture",
    ),
    (
        "serde",
        "MIT or Apache-2.0",
        "https://github.com/serde-rs/serde",
    ),
    (
        "serde_json",
        "MIT or Apache-2.0",
        "https://github.com/serde-rs/json",
    ),
    (
        "image",
        "MIT or Apache-2.0",
        "https://github.com/image-rs/image",
    ),
    ("zip", "MIT", "https://github.com/zip-rs/zip2"),
    (
        "tempfile",
        "MIT or Apache-2.0",
        "https://github.com/Stebalien/tempfile",
    ),
    (
        "anyhow",
        "MIT or Apache-2.0",
        "https://github.com/dtolnay/anyhow",
    ),
    (
        "parking_lot",
        "MIT or Apache-2.0",
        "https://github.com/Amanieu/parking_lot",
    ),
    (
        "libloading",
        "ISC",
        "https://github.com/nagisa/rust_libloading",
    ),
    (
        "raw-window-handle",
        "MIT, Apache-2.0 or Zlib",
        "https://github.com/rust-windowing/raw-window-handle",
    ),
    (
        "embed-resource",
        "MIT",
        "https://github.com/nabijaczleweli/rust-embed-resource",
    ),
    ("Lexend", "OFL-1.1", "https://github.com/googlefonts/lexend"),
];

impl Panel {
    pub(super) fn about(&self, cx: &mut Context<Self>) -> Div {
        let t = theme(cx);
        let open = self.components_open;
        let about = [Row::new("about-version", "FlyHighScaling")
            .meta(env!("CARGO_PKG_VERSION"))
            .end(
                Button::new("about-kofi")
                    .inset()
                    .icon(Glyph::Heart)
                    .label("Support on Ko-fi")
                    .on_click(|_, _, cx| cx.open_url(KOFI)),
            )
            .end(
                Button::new("about-github")
                    .inset()
                    .icon(Glyph::GitHub)
                    .label("GitHub")
                    .on_click(|_, _, cx| cx.open_url(REPOSITORY)),
            )];
        let components = disclosure(
            "about-components",
            "Open-source components",
            open,
            &t,
            cx.listener(move |panel, _, _, cx| {
                panel.components_open = !open;
                cx.notify();
            }),
        );
        stack()
            .child(group(about, &t))
            .child(components)
            .when(open, |stack| {
                stack.child(group(
                    COMPONENTS.iter().map(|&(name, license, home)| {
                        Row::new(SharedString::from(format!("component-{name}")), name)
                            .end(muted(license, &t))
                            .on_click(move |_, _, cx| cx.open_url(home))
                    }),
                    &t,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::COMPONENTS;

    #[test]
    fn every_dependency_is_listed() {
        let manifest = include_str!("../../Cargo.toml");
        let mut in_dependencies = false;
        for line in manifest.lines() {
            if line.starts_with('[') {
                in_dependencies = line.ends_with("dependencies]");
                continue;
            }
            let Some((name, _)) = line.split_once(" = ") else {
                continue;
            };
            if in_dependencies && !name.starts_with('#') {
                assert!(
                    COMPONENTS.iter().any(|(listed, _, _)| *listed == name),
                    "{name} is missing from About"
                );
            }
        }
    }
}
