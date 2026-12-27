fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rustc-link-lib=framework=GameController");
    }
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "server_choices",
            "connect_server",
            "cancel_chooser",
            "remove_recent",
            "retry_connection",
            "cancel_connection",
            "show_connection",
        ]),
    ))
    .expect("failed to build native app metadata");
}
