//! GIF over the pixel cap or the ledger, decoded in the core at 1/`div` of its size (roadmap
//! `eng-image-png-gif-scaled`). A GIF that fits whole goes to Blitz as before (`image`).
//!
//! The first frame only, still, as `image` shows it: placed on the logical screen, which is
//! transparent outside it. The frame is decoded whole as palette indices (1 B per pixel; an
//! interlaced frame needs all its passes), then shrunk through the palette, and freed before
//! Blitz gets the pixels.
//!
//! The header comes from our own walk of the blocks up to the first image descriptor, before
//! any decoder exists, so the frame's size is known and charged before it is allocated.

use std::io::Cursor;

use crate::shrink::{Shrink, scaled};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Header {
    /// The logical screen.
    pub width: u32,
    pub height: u32,
    /// The first frame: left, top, width, height.
    pub frame: [u32; 4],
    /// The file's logical screen was empty (0 on an axis): the screen is the first frame's
    /// extent, as browsers show such a GIF. `image` would make it an empty picture, so it is
    /// decoded here at every scale.
    pub screen_from_frame: bool,
}

/// The decoder's fixed heap besides the frame (LZW tables, palettes), measured with the
/// counting allocator at 37 KB beside the frame while it reads (`gif` 0.14, 300 x 200 and
/// 100 x 80 frames, `real_decode_peaks_stay_within_their_planned_peak_and_room`; an earlier
/// count gave 9 KB), charged with 25 % over it; it also holds about 8 B per frame column
/// (37 KB on a 3000 px wide frame).
const FIXED: u64 = 48 << 10;

impl Header {
    /// Whether the core decodes it at 1/`div` rather than Blitz's `image`: when it shrinks, or
    /// when `image` would give an empty picture (`screen_from_frame`).
    pub fn decoded_here(&self, div: u32) -> bool {
        div > 1 || self.screen_from_frame
    }

    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn frame_pixels(&self) -> u64 {
        u64::from(self.frame[2]) * u64::from(self.frame[3])
    }

    /// The output size at 1/`div`, rounded up.
    pub fn scaled(&self, div: u32) -> (u32, u32) {
        scaled(self.width, self.height, div)
    }

    /// Heap the decode peaks at, besides the encoded bytes, at 1/`div`.
    ///
    /// Not `decoded_here` (Blitz's decode through `image`): the screen as RGBA, the frame's
    /// indices (the decoder's buffer for its RGBA output), and the frame as RGBA too when it
    /// does not span the screen's width from its left edge.
    ///
    /// Decoded here (ours): the frame's indices, the RGBA output, the filter's sums and the
    /// decoder's own parts (left out at 1, as for PNG: transient, and small).
    pub fn decode_peak(&self, div: u32) -> usize {
        let [left, top, fw, fh] = self.frame;
        let total = if !self.decoded_here(div) {
            let spans = left == 0 && fw == self.width && top + fh <= self.height;
            let frame = if spans { 0 } else { 4 * self.frame_pixels() };
            (4 * self.pixels()).saturating_add(frame) + self.frame_pixels()
        } else {
            let (w, h) = self.scaled(div);
            self.frame_pixels()
                + 4 * u64::from(w) * u64::from(h)
                + 16 * u64::from(w)
                + 8 * u64::from(self.frame[2])
                + FIXED
        };
        usize::try_from(total).unwrap_or(usize::MAX)
    }
}

pub(crate) fn is_gif(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

/// The logical screen and the first image descriptor. `None` for anything else: no frame, a
/// truncated block, an empty frame. An empty screen takes the frame's extent.
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    if !is_gif(bytes) {
        return None;
    }
    let le = |i: usize| -> Option<u32> {
        Some(u32::from(u16::from_le_bytes([
            *bytes.get(i)?,
            *bytes.get(i + 1)?,
        ])))
    };
    let (width, height) = (le(6)?, le(8)?);
    let flags = *bytes.get(10)?;
    let mut i = 13usize;
    if flags & 0x80 != 0 {
        i += 3 << ((flags & 7) + 1);
    }
    loop {
        match *bytes.get(i)? {
            // An extension: its label, then sub-blocks up to an empty one.
            0x21 => {
                i += 2;
                loop {
                    let len = usize::from(*bytes.get(i)?);
                    i += 1 + len;
                    if len == 0 {
                        break;
                    }
                }
            }
            0x2c => {
                let frame = [le(i + 1)?, le(i + 3)?, le(i + 5)?, le(i + 7)?];
                if frame[2] == 0 || frame[3] == 0 {
                    return None;
                }
                let screen_from_frame = width == 0 || height == 0;
                let (width, height) = match screen_from_frame {
                    true => (frame[0] + frame[2], frame[1] + frame[3]),
                    false => (width, height),
                };
                return Some(Header {
                    width,
                    height,
                    frame,
                    screen_from_frame,
                });
            }
            _ => return None,
        }
    }
}

/// Decode the first frame at 1/`div` into RGBA8, with the output size `header.scaled(div)`.
pub(crate) fn decode_scaled(
    bytes: &[u8],
    header: &Header,
    div: u32,
) -> Result<((u32, u32), Vec<u8>), String> {
    let err = |e: gif::DecodingError| format!("GIF: {e}");
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::Indexed);
    let mut decoder = options.read_info(Cursor::new(bytes)).map_err(err)?;
    let frame = decoder
        .next_frame_info()
        .map_err(err)?
        .ok_or("GIF: no frame")?;
    let [left, top, fw, fh] = header.frame.map(|v| v as usize);
    let size = (frame.left, frame.top, frame.width, frame.height);
    if size.0 as usize != left
        || size.1 as usize != top
        || size.2 as usize != fw
        || size.3 as usize != fh
    {
        return Err("GIF: frame changed".into());
    }
    let transparent = frame.transparent;
    let palette = decoder.palette().map_err(err)?.to_vec();
    let mut indices = Vec::new();
    indices
        .try_reserve_exact(fw * fh)
        .map_err(|_| "GIF: no memory for the frame")?;
    indices.resize(fw * fh, 0);
    decoder.read_into_buffer(&mut indices).map_err(err)?;
    drop(decoder);
    let mut shrink =
        Shrink::new(header.width, header.height, div).map_err(|e| format!("GIF: {e}"))?;
    for y in 0..header.height as usize {
        let row = y
            .checked_sub(top)
            .filter(|&fy| fy < fh)
            .map(|fy| &indices[fy * fw..(fy + 1) * fw]);
        shrink.push(|x| {
            let Some(i) = row.and_then(|r| r.get(x.checked_sub(left)?)) else {
                return [0; 4];
            };
            // As `gif`'s RGBA output, which `image` shows: an index past the palette stays
            // zero, the transparent one keeps its colour.
            let Some(c) = palette.get(3 * usize::from(*i)..3 * usize::from(*i) + 3) else {
                return [0; 4];
            };
            let a = if transparent == Some(*i) { 0 } else { 255 };
            [c[0], c[1], c[2], a]
        });
    }
    shrink.finish().map_err(|e| format!("GIF: {e}"))
}
