fn main() {
    tauri_build::build();
    // Tauri embeds its manifest only in bin targets. The WebView example
    // also imports TaskDialogIndirect, which requires Common Controls v6.
    if cfg!(feature = "custom-protocol")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // Cargo copies the executable out of the hashed build directory
        // without the linker's default .exe.manifest sidecar.
        println!("cargo:rustc-link-arg-examples=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-examples=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}
