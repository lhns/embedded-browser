//! PNG over the pixel cap or the ledger, decoded in the core at 1/`div` of its size (roadmap
//! `eng-image-png-gif-scaled`). A PNG that fits whole goes to Blitz as before (`image`).
//!
//! - **Not interlaced:** row by row through `png`'s reader, each row into the box filter
//!   (`shrink`): the heap holds the output, one source row and the decoder's window.
//! - **Interlaced (Adam7):** the passes fill the whole frame first, so the frame is decoded in
//!   full (the decoder's own layout, 1-8 B per pixel), shrunk, and freed before Blitz gets the
//!   pixels. The charge holds the frame.
//!
//! The header comes from our own read of IHDR and the chunk heads before IDAT, before any
//! decoder exists, so a lying or absurd header costs nothing.

use std::io::Cursor;

use crate::shrink::Shrink;

/// What the chunks before the image data say, enough to bound the decode's memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Header {
    pub width: u32,
    pub height: u32,
    /// Bits per sample: 1, 2, 4, 8 or 16.
    pub depth: u8,
    /// PNG colour type: 0 grey, 2 RGB, 3 palette, 4 grey and alpha, 6 RGBA.
    pub color: u8,
    /// A tRNS chunk: grey, RGB and palette images decode with an alpha channel.
    pub trns: bool,
    pub interlaced: bool,
    /// The eXIf chunks before the image data, in bytes: `png` 0.18 cannot skip them, so it
    /// buffers and clones each. Other ancillary chunks it skips (ours ignores iCCP and text) or
    /// bounds (at most a few hundred bytes).
    pub exif: u32,
    /// An iCCP or text chunk before the image data. `image` keeps them, inflating the ICC
    /// profile to a size the header does not give, so such a PNG is decoded here even at full
    /// size (`decoded_here`), where they are skipped; the pixels are the same.
    pub side_chunks: bool,
}

/// The decoder's fixed heap besides its rows (inflate state, chunk buffer).
const FIXED: usize = 32 << 10;

impl Header {
    /// Whether the core decodes it at 1/`div` rather than Blitz's `image`: when it shrinks, or
    /// when `image` would keep chunks we cannot charge (`side_chunks`).
    pub fn decoded_here(&self, div: u32) -> bool {
        div > 1 || self.side_chunks
    }

    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The output size at 1/`div`, rounded up.
    pub fn scaled(&self, div: u32) -> (u32, u32) {
        (self.width.div_ceil(div), self.height.div_ceil(div))
    }

    /// Bytes per pixel of the decoder's output with `png`'s `EXPAND` (as `image` sets it):
    /// palette to RGB, low depths to 8 bits, tRNS to an alpha channel, 16 bits kept.
    pub fn out_bytes(&self) -> usize {
        let samples = match self.color {
            0 => 1 + usize::from(self.trns),
            2 | 3 => 3 + usize::from(self.trns),
            4 => 2,
            _ => 4,
        };
        samples * if self.depth == 16 { 2 } else { 1 }
    }

    /// One raw (filtered) row of the stream, with its filter byte.
    /// In u64, as every size here: a header may claim 2^31 - 1 pixels a side.
    fn raw_row(&self) -> u64 {
        let samples = match self.color {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            _ => 4,
        };
        (u64::from(self.width) * samples * u64::from(self.depth)).div_ceil(8) + 1
    }

    /// Heap the decode peaks at, besides the encoded bytes, at 1/`div`.
    ///
    /// At 1 (Blitz's decode through `image`): the decoder's output for the whole image, and its
    /// RGBA8 copy unless the output is RGBA8 already. A 16-bit RGBA image holds 12 B per pixel
    /// (8 and 4), over the raster's 8. Plus the decoder's own parts (`whole_decode_parts`):
    /// transient, and only the held raster stays on the ledger, so they cost only the fit.
    ///
    /// Ours (smaller, or at 1 a PNG with iCCP or text, `decoded_here`): the RGBA output, the
    /// filter's sums (16 B per output column), one output row of ours and the decoder's window;
    /// an interlaced image adds its whole frame.
    pub fn decode_peak(&self, div: u32) -> usize {
        let px = self.pixels();
        let out = self.out_bytes() as u64;
        let total = if !self.decoded_here(div) {
            let copy = if out == 4 && self.depth == 8 { 0 } else { 4 };
            // A 16-bit image is held twice before the RGBA8 copy (the decoder's bytes and
            // `image`'s samples), an interlaced one in its passes and the whole frame: measured
            // 21.8 B per pixel for RGBA16 and 7.5 for Adam7 RGBA8, against 12 and 4 before.
            let again = if self.depth == 16 || self.interlaced {
                out
            } else {
                0
            };
            (out + again + copy)
                .saturating_mul(px)
                .saturating_add(self.whole_decode_parts())
        } else {
            let (w, h) = self.scaled(div);
            let row = u64::from(self.width) * out;
            let frame = if self.interlaced {
                out.saturating_mul(px)
            } else {
                0
            };
            (4 * u64::from(w))
                .saturating_mul(u64::from(h))
                .saturating_add(16 * u64::from(w) + row)
                .saturating_add(self.window())
                .saturating_add(frame)
        };
        // eXIf: buffered as it is read, possibly doubled while the buffer grows, and cloned.
        let total = total.saturating_add(3 * u64::from(self.exif));
        usize::try_from(total).unwrap_or(usize::MAX)
    }

    /// What `image`'s whole decode holds besides its output and copy: its fixed parts, the raw
    /// rows and inflate's 32 KB window; it inflates into the output, not through a growing
    /// buffer as our row reader does (`window`). Measured with the counting allocator: a 64 x 32
    /// RGBA icon 46 KB, a 300 x 250 RGB picture 66 KB (`bigpage`'s, which `window` would have
    /// put at 559 KB) (`real_decode_peaks_stay_within_their_planned_peak_and_room`). Charged
    /// with 25 % or more over those: 80 KB and three raw rows.
    pub fn whole_decode_parts(&self) -> u64 {
        (80 << 10) + 3 * self.raw_row()
    }

    /// The decoder's own heap besides its output (measured with the counting allocator,
    /// `image_tests`): fixed parts, the current and previous raw rows, and its inflate buffer,
    /// which grows until a shift can free `max(4 rows, 128 KB)` and is held twice while it
    /// moves, so up to 4 times that; never more than 3 times the inflated stream (capacity
    /// doubled, and the old block live while it moves) and its growth steps.
    ///
    /// The 32 KB term is not 16 KB because Xtensa LLVM cannot compile `x + 16384` inside this
    /// `min` ("Cannot select Constant<16384>").
    pub fn window(&self) -> u64 {
        let raw = self.raw_row();
        let shift = (4 * raw).max(128 << 10);
        let stream = raw.saturating_mul(u64::from(self.height));
        let buffer = (4 * shift).min(stream.saturating_mul(3).saturating_add(32 << 10));
        (FIXED as u64) + 2 * raw + buffer
    }
}

pub(crate) fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// IHDR, checked as the PNG specification allows, and whether a tRNS comes before the first
/// IDAT. `None` for anything else: no IDAT, a truncated chunk, an impossible field.
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    if !is_png(bytes) {
        return None;
    }
    let ihdr = bytes.get(8..33)?;
    if ihdr[..8] != *b"\0\0\0\x0dIHDR" {
        return None;
    }
    let be = |i: usize| u32::from_be_bytes(ihdr[i..i + 4].try_into().unwrap());
    let (width, height) = (be(8), be(12));
    let (depth, color) = (ihdr[16], ihdr[17]);
    let depths: &[u8] = match color {
        0 => &[1, 2, 4, 8, 16],
        3 => &[1, 2, 4, 8],
        2 | 4 | 6 => &[8, 16],
        _ => return None,
    };
    let max = 1 << 31;
    if width == 0
        || height == 0
        || width >= max
        || height >= max
        || !depths.contains(&depth)
        || ihdr[18] != 0
        || ihdr[19] != 0
        || ihdr[20] > 1
    {
        return None;
    }
    let mut trns = false;
    let mut exif = 0u32;
    let mut side_chunks = false;
    let mut i = 33usize;
    loop {
        let head = bytes.get(i..i.checked_add(8)?)?;
        let len = u32::from_be_bytes(head[..4].try_into().unwrap());
        match &head[4..8] {
            b"IDAT" => break,
            b"tRNS" => trns = true,
            b"eXIf" => exif = exif.saturating_add(len),
            b"iCCP" | b"tEXt" | b"zTXt" | b"iTXt" => side_chunks = true,
            _ => {}
        }
        i = i.checked_add(12)?.checked_add(len as usize)?;
    }
    Some(Header {
        width,
        height,
        depth,
        color,
        trns,
        interlaced: ihdr[20] == 1,
        exif,
        side_chunks,
    })
}

/// Decode at 1/`div` into RGBA8, with the output size `header.scaled(div)`.
pub(crate) fn decode_scaled(
    bytes: &[u8],
    header: &Header,
    div: u32,
) -> Result<((u32, u32), Vec<u8>), String> {
    let err = |e: png::DecodingError| format!("PNG: {e}");
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().map_err(err)?;
    let info = reader.info();
    if (info.width, info.height, info.interlaced)
        != (header.width, header.height, header.interlaced)
    {
        return Err("PNG: header changed".into());
    }
    let (color, depth) = reader.output_color_type();
    let line = reader
        .output_line_size(header.width)
        .ok_or("PNG: row size")?;
    if line != header.out_bytes() * header.width as usize {
        return Err("PNG: row size changed".into());
    }
    let samples = color.samples();
    let wide = depth == png::BitDepth::Sixteen;
    let mut shrink =
        Shrink::new(header.width, header.height, div).map_err(|e| format!("PNG: {e}"))?;
    if header.interlaced {
        let mut frame = Vec::new();
        let len = line * header.height as usize;
        frame
            .try_reserve_exact(len)
            .map_err(|_| "PNG: no memory for the frame")?;
        frame.resize(len, 0);
        reader.next_frame(&mut frame).map_err(err)?;
        for row in frame.chunks_exact(line) {
            shrink.push(|x| rgba(row, x, samples, wide));
        }
    } else {
        let mut row = vec![0; line];
        while reader.read_row(&mut row).map_err(err)?.is_some() {
            shrink.push(|x| rgba(&row, x, samples, wide));
        }
    }
    shrink.finish().map_err(|e| format!("PNG: {e}"))
}

/// Pixel `x` of an expanded row as RGBA8, as `image`'s `into_rgba8` converts it: 16-bit
/// samples rounded to 8 bits, grey copied to red, green and blue.
fn rgba(row: &[u8], x: usize, samples: usize, wide: bool) -> [u8; 4] {
    let s = |i: usize| -> u8 {
        if wide {
            let at = 2 * (x * samples + i);
            let v = u32::from(u16::from_be_bytes([row[at], row[at + 1]]));
            ((v + 128) / 257) as u8
        } else {
            row[x * samples + i]
        }
    };
    match samples {
        1 => [s(0), s(0), s(0), 255],
        2 => [s(0), s(0), s(0), s(1)],
        3 => [s(0), s(1), s(2), 255],
        _ => [s(0), s(1), s(2), s(3)],
    }
}
