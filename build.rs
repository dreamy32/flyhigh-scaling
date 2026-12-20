use std::{env, fs, path::PathBuf};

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

    // Render the .rc and manifest templates with the crate version
    // (0.1.0-b -> numeric 0,1,0,0) so the binary's VERSIONINFO and
    // assemblyIdentity can never drift from Cargo.toml.
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numeric = format!(
        "{},{},{},0",
        env::var("CARGO_PKG_VERSION_MAJOR").unwrap(),
        env::var("CARGO_PKG_VERSION_MINOR").unwrap(),
        env::var("CARGO_PKG_VERSION_PATCH").unwrap(),
    );
    let assets = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    // Forward slashes: accepted by both rc.exe and windres, and no
    // backslash escaping to get wrong inside the quoted paths.
    let assets = assets.to_string_lossy().replace('\\', "/");
    let render = |name: &str| {
        fs::read_to_string(format!("{assets}/{name}"))
            .unwrap_or_else(|error| panic!("reading assets/{name}: {error}"))
            .replace("@VERSION_NUMERIC@", &numeric)
            .replace("@VERSION_DOTTED@", &numeric.replace(',', "."))
            .replace("@VERSION@", &version)
            .replace("@ASSETS@", &assets)
    };

    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // The .rc references the manifest by bare filename, so both
    // rendered files sit side by side in OUT_DIR.
    fs::write(
        out.join("flyhighscaling.manifest.xml"),
        render("flyhighscaling.manifest.xml"),
    )
    .unwrap();
    let rc = out.join("flyhighscaling.rc");
    fs::write(&rc, render("flyhighscaling.rc")).unwrap();

    // manifest_required: the manifest carries the requested
    // execution level, so a build that cannot compile resources
    // must fail rather than ship without it.
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
