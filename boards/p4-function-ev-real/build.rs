fn main() {
    // Emit the ESP-IDF linker arguments (no-op for host builds).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("espidf") {
        embuild::espidf::sysenv::output();
        // A linker map next to the ELF (target/<triple>/release/firmware.map), for
        // scripts/map-attribution.py. After ESP-IDF's arguments, so this -Map wins.
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        let map = out.ancestors().nth(3).unwrap().join("firmware.map");
        println!("cargo:rustc-link-arg=-Wl,-Map={}", map.display());
    }
}
