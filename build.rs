use std::{env, fs, path::Path};

fn main() {
    for path in [
        "Cargo.toml",
        "assets/flyhighscaling.rc",
        "assets/flyhighscaling.manifest.xml",
        "assets/flyhighscaling.ico",
        "assets/flyhighscaling-running.ico",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap())
        .join(",");
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("flyhighscaling-version.h"),
        format!("#define VERSION_NUMBERS {numbers},0\n#define VERSION_TEXT \"{version}\"\n"),
    )
    .unwrap();
    embed_resource::compile("assets/flyhighscaling.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
