//! Panel pixel formats (ADR 0012): what a rasterized row becomes, and what the strip cache, the
//! keyboard buffer and the render sinks hold.
//!
//! Every format converts premultiplied RGBA over white in one place, a row at a time, with the
//! 4x4 Bayer threshold of each pixel's page point (screen point for fixed boxes and the
//! keyboard), so a strip, a damage rect and a blit of the same point agree, and an unchanged
//! re-render gives identical pixels. Each conversion runs from one table per threshold.

use embedded_graphics_core::pixelcolor::raw::RawU16;
use embedded_graphics_core::pixelcolor::{BinaryColor, Gray2, Gray4, PixelColor, Rgb565, Rgb888};

mod sealed {
    pub trait Sealed {}
}

/// A panel's pixel format: the embedded-graphics colour type the core converts its rasters to.
/// Implemented by the core for [`Rgb565`] (LCDs, the default), [`Gray4`] (16 levels), [`Gray2`]
/// (4 levels), [`BinaryColor`] (2 levels, `Off` is black) and [`Rgb888`] (24-bit screens such as
/// a desktop window; not dithered, 4 bytes a pixel).
///
/// A [`Browser`](crate::Browser) is compiled for one format, its type parameter `P`, so there
/// is no per-pixel branch on the format.
pub trait PanelPixel: PixelColor + sealed::Sealed + 'static {
    /// A stored pixel: the colour's raw value, unpacked. `u16` (`r << 11 | g << 5 | b`) for
    /// `Rgb565`. For the gray formats a `u8` holding the gray level, from 0 (black) to 15, 3 or
    /// 1 (white); packing to the driver's bits per pixel belongs to the panel backend.
    type Px: Copy + Default + Eq + Send + Sync + std::fmt::Debug + 'static;
    /// White: what pages composite over, and what a strip that is not ready shows.
    const WHITE: Self::Px;
    /// Append one row of premultiplied RGBA over white to `out`, dithered with the Bayer
    /// threshold of point `(x0 + col, y)`.
    fn convert_row(rgba: &[u8], x0: u32, y: u32, out: &mut Vec<Self::Px>);
    /// The colour of a stored pixel.
    fn color(px: Self::Px) -> Self;
}

/// 4x4 Bayer matrix. The threshold depends on the position of a pixel only.
pub(crate) const BAYER: [[u32; 4]; 4] =
    [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// RGB888 to RGB565 with ordered dithering: threshold `t` (0..16) shifts the rounding point
/// of each channel. 0 and 255 stay exact (white is `0xFFFF`). The reference for the tables.
#[cfg(test)]
pub(crate) fn to_rgb565(r: u32, g: u32, b: u32, t: u32) -> u16 {
    let offset = (2 * t + 1) * 255 / 32;
    let q = |c: u32, max: u32| (c.min(255) * max + offset) / 255;
    ((q(r, 31) << 11) | (q(g, 63) << 5) | q(b, 31)) as u16
}

/// A channel or luma (0..=255) quantised to `0..=max` per threshold, `[t][c]`: the rounding
/// point is shifted by `t` as in [`to_rgb565`], so 0 and 255 stay exact at every threshold.
pub(crate) const fn levels(max: u32) -> [[u8; 256]; 16] {
    let mut out = [[0; 256]; 16];
    let mut t = 0;
    while t < 16 {
        let offset = (2 * t as u32 + 1) * 255 / 32;
        let mut c = 0;
        while c < 256 {
            out[t][c] = ((c as u32 * max + offset) / 255) as u8;
            c += 1;
        }
        t += 1;
    }
    out
}

/// [`to_rgb565`]'s channel levels per threshold, for 5 and 6 bits (8 KB of flash).
static LEVELS5: [[u8; 256]; 16] = levels(31);

static LEVELS6: [[u8; 256]; 16] = levels(63);

impl sealed::Sealed for Rgb565 {}

impl PanelPixel for Rgb565 {
    type Px = u16;
    const WHITE: u16 = 0xffff;

    /// [`to_rgb565`] with the [`BAYER`] threshold of point `(x0 + col, y)`, by table.
    fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u16>) {
        let row = BAYER[(y & 3) as usize];
        // The thresholds repeat every 4 columns: one pair of tables per column of a group.
        let tables: [(&[u8; 256], &[u8; 256]); 4] = std::array::from_fn(|k| {
            let t = row[(x0 as usize + k) & 3] as usize;
            (&LEVELS5[t], &LEVELS6[t])
        });
        out.extend(
            line.chunks_exact(4)
                .enumerate()
                .map(|(col, p)| rgb565(p, tables[col & 3])),
        );
    }

    fn color(px: u16) -> Self {
        Rgb565::from(RawU16::new(px))
    }
}

#[inline]
fn rgb565(p: &[u8], (l5, l6): (&[u8; 256], &[u8; 256])) -> u16 {
    if p[3] == 0 {
        // Transparent: white, exact at every threshold.
        return 0xffff;
    }
    let a = 255 - p[3];
    // `c <= alpha` in premultiplied RGBA, so `c + 255 - alpha` stays within a byte; saturating
    // is `to_rgb565`'s clamp otherwise.
    let c = |v: u8| usize::from(v.saturating_add(a));
    (u16::from(l5[c(p[0])]) << 11) | (u16::from(l6[c(p[1])]) << 5) | u16::from(l5[c(p[2])])
}

/// Gray levels per threshold for 16, 4 and 2 levels (4 KB of flash each, linked only into a
/// build that uses the format).
static GRAY16: [[u8; 256]; 16] = levels(15);

static GRAY4: [[u8; 256]; 16] = levels(3);

static GRAY2: [[u8; 256]; 16] = levels(1);

/// One row as gray levels: the luma of each pixel over white, quantised by `table` at the
/// [`BAYER`] threshold of point `(x0 + col, y)`.
#[inline]
fn gray_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u8>, table: &[[u8; 256]; 16]) {
    let row = BAYER[(y & 3) as usize];
    let tables: [&[u8; 256]; 4] =
        std::array::from_fn(|k| &table[row[(x0 as usize + k) & 3] as usize]);
    out.extend(
        line.chunks_exact(4)
            .enumerate()
            .map(|(col, p)| tables[col & 3][luma(p)]),
    );
}

/// Y = (77 R + 150 G + 29 B) >> 8 of a premultiplied pixel over white. The weights sum to 256,
/// so white is 255 and black 0; a transparent pixel is white.
#[inline]
pub(crate) fn luma(p: &[u8]) -> usize {
    let a = 255 - p[3];
    let c = |v: u8| u32::from(v.saturating_add(a));
    ((77 * c(p[0]) + 150 * c(p[1]) + 29 * c(p[2])) >> 8) as usize
}

impl sealed::Sealed for Gray4 {}

impl PanelPixel for Gray4 {
    type Px = u8;
    const WHITE: u8 = 15;

    fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u8>) {
        gray_row(line, x0, y, out, &GRAY16);
    }

    fn color(px: u8) -> Self {
        Gray4::new(px)
    }
}

impl sealed::Sealed for Gray2 {}

impl PanelPixel for Gray2 {
    type Px = u8;
    const WHITE: u8 = 3;

    fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u8>) {
        gray_row(line, x0, y, out, &GRAY4);
    }

    fn color(px: u8) -> Self {
        Gray2::new(px)
    }
}

impl sealed::Sealed for BinaryColor {}

impl PanelPixel for BinaryColor {
    type Px = u8;
    const WHITE: u8 = 1;

    fn convert_row(line: &[u8], x0: u32, y: u32, out: &mut Vec<u8>) {
        gray_row(line, x0, y, out, &GRAY2);
    }

    fn color(px: u8) -> Self {
        BinaryColor::from(px != 0)
    }
}

impl sealed::Sealed for Rgb888 {}

/// 24-bit colour for screens that show it (a desktop window, docs/desktop.md): `Px` is
/// `0x00RRGGBB` in a `u32`, the layout of softbuffer and most window systems, so a frame needs
/// no conversion. Exact, so no dithering; twice the strip cache of RGB565.
impl PanelPixel for Rgb888 {
    type Px = u32;
    const WHITE: u32 = 0x00ff_ffff;

    fn convert_row(line: &[u8], _x0: u32, _y: u32, out: &mut Vec<u32>) {
        out.extend(line.chunks_exact(4).map(|p| {
            // Premultiplied over white: `c + 255 - alpha`, within a byte since `c <= alpha`.
            let a = 255 - p[3];
            let c = |v: u8| u32::from(v.saturating_add(a));
            (c(p[0]) << 16) | (c(p[1]) << 8) | c(p[2])
        }));
    }

    fn color(px: u32) -> Self {
        Rgb888::new((px >> 16) as u8, (px >> 8) as u8, px as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Premultiplied pixels: every alpha and channel value, not a multiple of 4 pixels.
    fn line() -> Vec<u8> {
        let mut line = Vec::new();
        for a in 0..=255u32 {
            for c in 0..=255u32 {
                line.extend([c.min(a), (c * 7 % 256).min(a), (255 - c).min(a), a].map(|v| v as u8));
            }
        }
        line.truncate(line.len() - 4);
        line
    }

    fn check_gray<P: PanelPixel<Px = u8>>(max: u32) {
        let line = line();
        for y in 0..4 {
            for x0 in 0..4 {
                let mut out = Vec::new();
                P::convert_row(&line, x0, y, &mut out);
                for (col, (p, got)) in line.chunks_exact(4).zip(out).enumerate() {
                    let over = |c: u8| u32::from(c) + 255 - u32::from(p[3]);
                    let l = (77 * over(p[0]) + 150 * over(p[1]) + 29 * over(p[2])) >> 8;
                    let t = BAYER[y as usize][(x0 as usize + col) & 3];
                    let offset = (2 * t + 1) * 255 / 32;
                    assert_eq!(u32::from(got), (l * max + offset) / 255, "{p:?}");
                }
            }
        }
        // White and black are exact at every threshold; transparent is white.
        for (rgba, want) in [
            ([255, 255, 255, 255], max),
            ([0, 0, 0, 255], 0),
            ([0; 4], max),
        ] {
            for y in 0..4 {
                for x0 in 0..4 {
                    let mut out = Vec::new();
                    P::convert_row(&rgba.repeat(4), x0, y, &mut out);
                    assert!(
                        out.iter().all(|&v| u32::from(v) == want),
                        "{rgba:?} {out:?}"
                    );
                }
            }
        }
        assert_eq!(u32::from(P::WHITE), max);
    }

    #[test]
    fn gray_rows_equal_the_luma_dither_formula() {
        check_gray::<Gray4>(15);
        check_gray::<Gray2>(3);
        check_gray::<BinaryColor>(1);
    }

    #[test]
    fn stored_pixels_are_the_raw_colour_values() {
        use embedded_graphics_core::pixelcolor::GrayColor;
        assert_eq!(Gray4::color(15), <Gray4 as GrayColor>::WHITE);
        assert_eq!(Gray2::color(0), <Gray2 as GrayColor>::BLACK);
        assert_eq!(BinaryColor::color(0), BinaryColor::Off);
        assert_eq!(BinaryColor::color(1), BinaryColor::On);
        assert_eq!(Rgb565::color(0xffff), Rgb565::new(31, 63, 31));
        assert_eq!(Rgb888::color(0x0012_3456), Rgb888::new(0x12, 0x34, 0x56));
        assert_eq!(
            Rgb888::color(<Rgb888 as PanelPixel>::WHITE),
            <Rgb888 as embedded_graphics_core::pixelcolor::RgbColor>::WHITE
        );
    }

    #[test]
    fn rgb888_rows_are_exact_over_white() {
        let mut out = Vec::new();
        // Opaque red, transparent, half-transparent black (premultiplied: 0 with alpha 128).
        let line = [255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 128];
        Rgb888::convert_row(&line, 3, 5, &mut out);
        assert_eq!(out, [0x00ff_0000, 0x00ff_ffff, 0x007f_7f7f]);
    }
}
