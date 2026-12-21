fn main() {
    // `ElementHandle` lookups in tests/ui_headless.rs need Slint's debug
    // info. Debug-profile builds only, so release binaries are unchanged.
    let debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(debug);
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
}
