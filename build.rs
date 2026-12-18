fn main() {
    println!("cargo:rerun-if-changed=assets/flyhighscaling.rc");
    println!("cargo:rerun-if-changed=assets/flyhighscaling.ico");
    println!("cargo:rerun-if-changed=assets/flyhighscaling-running.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/flyhighscaling.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
