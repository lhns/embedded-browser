fn main() {
    // Emit the ESP-IDF linker arguments (no-op for host builds).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("espidf") {
        embuild::espidf::sysenv::output();
        // A linker map next to the ELF (target/<triple>/release/firmware.map), for
        // scripts/map-attribution.py. After ESP-IDF's arguments, so this -Map wins. OUT_DIR is
        // <release>/build/<pkg>-<hash>/out, or <release>/build/<pkg>/<hash>/out in newer cargo.
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let release = out
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "build"))
            .and_then(|p| p.parent())
            .unwrap();
        println!(
            "cargo:rustc-link-arg=-Wl,-Map={}",
            release.join("firmware.map").display()
        );
    }
}
