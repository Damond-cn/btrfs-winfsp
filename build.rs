fn main() {
    #[cfg(feature = "winfsp-mount")]
    {
        winfsp::build::winfsp_link_delayload();
    }

    // Embed UAC requireAdministrator manifest into Windows MSVC release binaries so
    // the distributed executable automatically requests elevation for raw disk access,
    // while keeping `cargo test` (dev/test profile) runnable without elevation.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("PROFILE").as_deref() == Ok("release")
    {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'"
        );
    }
}
