//! Embedded fonts for `embedded-browser`.
//!
//! The font bytes are `'static`: on the device they live in flash, not on the heap.
//! Noto Sans Regular and Bold serve every generic family (sans-serif, serif, monospace,
//! system-ui); italics are synthesized. Blitz's built-in UA stylesheet is used as is.
//!
//! With the `fonts-wgl4` feature (the ESP32-S3 board) the same fonts are cut down to about WGL4
//! (`fonts-wgl4/README.md`); glyphs outside it fall back as for any missing glyph.

/// Noto Sans Regular (Apache-2.0).
#[cfg(not(feature = "fonts-wgl4"))]
pub const NOTO_SANS_REGULAR: &[u8] = include_bytes!("../fonts/NotoSans-Regular.ttf");
/// Noto Sans Bold (Apache-2.0).
#[cfg(not(feature = "fonts-wgl4"))]
pub const NOTO_SANS_BOLD: &[u8] = include_bytes!("../fonts/NotoSans-Bold.ttf");
/// Noto Sans Regular, WGL4 subset (Apache-2.0).
#[cfg(feature = "fonts-wgl4")]
pub const NOTO_SANS_REGULAR: &[u8] = include_bytes!("../fonts-wgl4/NotoSans-Regular.ttf");
/// Noto Sans Bold, WGL4 subset (Apache-2.0).
#[cfg(feature = "fonts-wgl4")]
pub const NOTO_SANS_BOLD: &[u8] = include_bytes!("../fonts-wgl4/NotoSans-Bold.ttf");

/// Every embedded font, registered for all generic families.
pub const FONTS: &[&[u8]] = &[NOTO_SANS_REGULAR, NOTO_SANS_BOLD];

#[cfg(test)]
mod tests {
    use skrifa::{FontRef, MetadataProvider};

    // The subset files are checked whichever feature is on, so the host test run covers them.
    const WGL4: [&[u8]; 2] = [
        include_bytes!("../fonts-wgl4/NotoSans-Regular.ttf"),
        include_bytes!("../fonts-wgl4/NotoSans-Bold.ttf"),
    ];

    #[test]
    fn fonts_are_truetype() {
        for f in super::FONTS.iter().chain(&WGL4) {
            assert_eq!(&f[..4], &[0, 1, 0, 0]);
        }
    }

    /// The characters of `text` the font has no glyph for (they would render as fallback boxes).
    fn missing(font: &[u8], text: &str) -> String {
        let cmap = FontRef::new(font).unwrap().charmap();
        text.chars().filter(|c| cmap.map(*c).is_none()).collect()
    }

    #[test]
    fn wgl4_subset_covers_latin_greek_cyrillic_and_symbols() {
        let samples = [
            "The quick brown fox, 0123456789 !?&@#%",
            "Café über naïve Ångström ß © ± ½",
            "Łódź Čeština Őű ğ ş ı Ž Ț ș ơ",
            "Αλφα βήτα Ωμέγα",
            "Привет мир Ёё Яы",
            "€ – — “” … • ™ ← → ↑ ↓ ≠ ≤ ■",
        ];
        for font in WGL4 {
            for text in samples {
                assert_eq!(
                    missing(font, text),
                    "",
                    "no glyph in the subset for {text:?}"
                );
            }
        }
    }

    #[test]
    fn cjk_and_vietnamese_are_not_in_the_subset() {
        // They fall back as for any glyph the fonts lack: the subset adds no coverage.
        for font in WGL4.iter().chain(super::FONTS) {
            assert_eq!(missing(font, "中文あ한"), "中文あ한");
        }
        for font in WGL4 {
            assert_eq!(missing(font, "Ạệ"), "Ạệ");
        }
    }
}
