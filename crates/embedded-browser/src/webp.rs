//! WebP in the core (roadmap `eng-webp-images`, `eng-webp-shrink-decode`): the header for the
//! caps and the charge, and the decode to the RGBA pixels Blitz takes through
//! `NetHandler::pixels`, as for JPEG (ADR 0014). A still lossy WebP decodes macroblock row by row
//! through our `image-webp` fork (ADR 0031) and is box-filtered to 1/2, 1/4 or 1/8 as the rows
//! come, so a large one holds its output and a strip, not the whole picture. Lossless and
//! animated ones decode whole (lossless back-references reach any earlier pixel), then shrink;
//! an animated one shows its first frame, like a GIF.
//!
//! The header comes from our own walk of the RIFF chunks, not from the decoder, and refuses
//! (no header: a placeholder) what the decoder would allocate for unchecked:
//! - a small canvas over a large VP8 frame: the lossy decoder sizes its planes from the frame;
//! - VP8 partition sizes past the chunk: the decoder allocates each before reading it;
//! - a lossless stream's Huffman tables are counted from its bits (`webp_lossless`) and charged.

use std::io::Cursor;

use crate::webp_lossless;

/// What the chunks say, enough to bound the decode's memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Header {
    pub width: u32,
    pub height: u32,
    /// The decoder's output has alpha (RGBA); otherwise RGB.
    pub alpha: bool,
    pub animated: bool,
    /// The first frame's bitstream (the image's, when still).
    pub frame: Frame,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    /// VP8 (lossy) rather than VP8L (lossless).
    pub lossy: bool,
    /// A lossy frame with an alpha plane: the decoder reads an ALPH chunk.
    pub alph: bool,
    /// The VP8 or VP8L chunk's size: a lossy decode copies its partitions.
    pub data: usize,
    /// What a lossless stream (the VP8L bitstream, or a compressed ALPH) holds besides its
    /// output: tables, transform data, the entropy image (`webp_lossless::heap`).
    pub heap: u64,
}

impl Header {
    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The output size at 1/`div` (1, 2, 4 or 8), rounded up as JPEG's.
    pub fn scaled(&self, div: u32) -> (u32, u32) {
        (self.width.div_ceil(div), self.height.div_ceil(div))
    }

    /// A still lossy image decodes row by row (`decode_scaled`); anything else whole.
    pub fn streams(&self) -> bool {
        self.frame.lossy && !self.animated
    }

    /// The largest picture the decode holds at 1/`div`, for the pixel cap: the output if the
    /// image streams without an alpha plane; else the full size, which the decode (or the
    /// alpha plane) holds whatever the output.
    pub fn held_pixels(&self, div: u32) -> u64 {
        if self.streams() && !self.frame.alph {
            let (w, h) = self.scaled(div);
            u64::from(w) * u64::from(h)
        } else {
            self.pixels()
        }
    }

    /// Heap the decode at 1/`div` peaks at, besides the encoded bytes, from `image-webp`'s
    /// allocations (0.2.5 and our fork, ADR 0031): our RGBA output and the decoder's buffers live
    /// at the same time. A counting allocator checks it (`image_tests`).
    pub fn decode_peak(&self, div: u32) -> usize {
        // In u64: a canvas can be 2^24 pixels a side, and the targets are 32-bit.
        let px = self.pixels();
        let frame = &self.frame;
        let fpx = u64::from(frame.width) * u64::from(frame.height);
        let (ow, oh) = self.scaled(div);
        // The output, and the box filter's sums of an output row (4 x u32 per pixel).
        let out = 4 * u64::from(ow) * u64::from(oh) + 16 * u64::from(ow);
        // An alpha plane (1 B per pixel), charged as if decoded through a lossless RGBA image
        // (compressed), whichever ALPH chunk the decoder reads.
        let alpha = if frame.alph { 5 * fpx } else { 0 };
        let mbw = u64::from(frame.width.div_ceil(16));
        let total = if self.streams() {
            // Row by row: two macroblock rows of Y, U and V (768 B per macroblock column), the
            // borders and modes above (128 B), a strip of 16 rows, and the partitions: the last
            // one is read into a growing buffer (up to twice its size), then copied. The alpha plane is decoded first, then held.
            let bpp = if frame.alph { 4 } else { 3 };
            let rows = 896 * mbw + 16 * bpp * u64::from(frame.width) + 3 * frame.data as u64;
            let plane = if frame.alph { fpx } else { 0 };
            out.saturating_add((alpha.saturating_add(frame.heap)).max(plane + rows))
        } else {
            // Whole, into a full-size RGBA image, then shrunk into the output and freed.
            let whole = if self.animated {
                // The canvas (RGBA), then the frame: RGB, or RGBA with or without an alpha
                // plane (decoded first, then held). A lossy frame: Y, U and V planes padded to
                // 16 x 16 macroblocks (384 B each), the macroblock modes (with growth room),
                // and the copied partitions.
                let planes = 432 * mbw * u64::from(frame.height.div_ceil(16)) + frame.data as u64;
                let frame_peak = match (frame.lossy, frame.alph) {
                    (true, false) => 3 * fpx + planes,
                    (true, true) => (4 * fpx + planes + fpx).max(alpha),
                    (false, _) => 4 * fpx,
                };
                4 * px + frame_peak
            } else if self.alpha {
                0
            } else {
                // Lossless without alpha decodes to RGBA, then copies RGB out.
                4 * px
            };
            // The decoder's tables and sub-images go before the shrink.
            let shrink = if div > 1 { out } else { 0 };
            (4 * px).saturating_add(whole.saturating_add(frame.heap).max(shrink))
        };
        // Fixed parts: the decoder.
        let total = total.saturating_add(16_384);
        usize::try_from(total).unwrap_or(usize::MAX)
    }
}

pub(crate) fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
}

/// One chunk: its FourCC and payload (cut at the end of `bytes`). Offsets in u64: a size near
/// 4 GB wraps a 32-bit `usize`, and the walk must still move on to the end.
fn chunks(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut i = 0usize;
    std::iter::from_fn(move || {
        let head = bytes.get(i..i.checked_add(8)?)?;
        let size = u64::from(u32::from_le_bytes(head[4..8].try_into().ok()?));
        let rest = &bytes[i + 8..];
        let body = &rest[..usize::try_from(size).map_or(rest.len(), |s| s.min(rest.len()))];
        let next = (i as u64 + 8 + size + (size & 1)).min(bytes.len() as u64);
        i = next as usize;
        Some((&head[..4], body))
    })
}

/// VP8's boolean decoder (RFC 6386, section 7), for the frame header's fields up to the
/// partition count. Past the end it reads zeros, as libvpx does.
struct BoolReader<'a> {
    data: &'a [u8],
    pos: usize,
    value: u32,
    range: u32,
    bit_count: u32,
}

impl<'a> BoolReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        let byte = |i: usize| u32::from(data.get(i).copied().unwrap_or(0));
        Self {
            data,
            pos: 2,
            value: byte(0) << 8 | byte(1),
            range: 255,
            bit_count: 0,
        }
    }

    fn bool(&mut self, prob: u32) -> bool {
        let split = 1 + (((self.range - 1) * prob) >> 8);
        let big = split << 8;
        let bit = self.value >= big;
        if bit {
            self.range -= split;
            self.value -= big;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.bit_count += 1;
            if self.bit_count == 8 {
                self.bit_count = 0;
                self.value |= u32::from(self.data.get(self.pos).copied().unwrap_or(0));
                self.pos += 1;
            }
        }
        bit
    }

    fn literal(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | u32::from(self.bool(128)))
    }

    /// A flag, then if set a magnitude of `n` bits and a sign.
    fn optional_signed(&mut self, n: u32) {
        if self.bool(128) {
            self.literal(n + 1);
        }
    }
}

/// The partition count from a VP8 key frame's first partition (RFC 6386, section 9.2-9.5).
fn partitions(first: &[u8]) -> u32 {
    let mut b = BoolReader::new(first);
    b.literal(2); // colour space, clamping
    if b.bool(128) {
        // Segmentation: map update, data update.
        let update_map = b.bool(128);
        if b.bool(128) {
            b.bool(128); // absolute or delta
            (0..4).for_each(|_| b.optional_signed(7));
            (0..4).for_each(|_| b.optional_signed(6));
        }
        if update_map {
            for _ in 0..3 {
                if b.bool(128) {
                    b.literal(8);
                }
            }
        }
    }
    b.literal(1 + 6 + 3); // filter type, level, sharpness
    if b.bool(128) && b.bool(128) {
        (0..8).for_each(|_| b.optional_signed(6));
    }
    1 << b.literal(2)
}

/// Whether a VP8 bitstream's partitions lie within it: `image-webp` allocates the first
/// partition and each DCT partition at its declared size (up to 16 MB) before reading it.
fn partitions_fit(body: &[u8]) -> bool {
    let tag = u32::from(body[0]) | u32::from(body[1]) << 8 | u32::from(body[2]) << 16;
    let first = (tag >> 5) as usize;
    let Some(rest) = body.get(10..).and_then(|r| r.get(first..)) else {
        return false;
    };
    let n = partitions(&body[10..10 + first]) as usize;
    let Some(sizes) = rest.get(..3 * (n - 1)) else {
        return false;
    };
    let declared: usize = sizes.chunks(3).map(|s| u24(s) as usize).sum();
    declared <= rest.len() - sizes.len()
}

fn u24(b: &[u8]) -> u32 {
    u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16
}

/// The size a VP8 or VP8L bitstream declares.
fn bitstream(fourcc: &[u8], body: &[u8]) -> Option<(u32, u32, bool)> {
    match fourcc {
        b"VP8 " => {
            let b = body.get(..10)?;
            // A key frame, then the start code.
            if b[0] & 1 != 0 || b[3..6] != [0x9d, 0x01, 0x2a] {
                return None;
            }
            let w = u32::from(u16::from_le_bytes([b[6], b[7]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([b[8], b[9]]) & 0x3fff);
            partitions_fit(body).then_some((w, h, true))
        }
        b"VP8L" => {
            let b = body.get(..5)?;
            if b[0] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1, false))
        }
        _ => None,
    }
}

/// The heap a compressed ALPH chunk's lossless stream holds, 0 for a raw one.
fn alph_heap(alph: &[u8], width: u32, height: u32) -> Option<u64> {
    match alph.first()? & 3 {
        0 => Some(0),
        1 => webp_lossless::heap(&alph[1..], width, height, true),
        _ => None,
    }
}

/// The frame whose chunks are `inner` (a still image's after VP8X, or an ANMF's payload after
/// its 16-byte frame header): its bitstream, which must be `width` x `height`, and its ALPH.
/// In an animation frame the decoder takes the chunk after an ALPH as the bitstream whatever
/// its FourCC, so there (`strict`) the frame must be VP8L, VP8, or ALPH then VP8, nothing else
/// first. A still image's chunks are looked up by FourCC (the first of each): others may come
/// between, and its ALPH anywhere; it is read if `alpha` (the VP8X flag).
/// `walk`: the canvas is within the pixel cap, so a lossless stream is walked for its heap;
/// otherwise the heap is unknown and charged as all there is (the image is a placeholder).
fn frame(
    inner: &[u8],
    width: u32,
    height: u32,
    strict: bool,
    alpha: bool,
    walk: bool,
) -> Option<Frame> {
    let mut alph: Option<&[u8]> = None;
    let mut stream = None;
    for (fourcc, body) in chunks(inner) {
        if strict
            && !matches!(
                (alph.is_some(), fourcc),
                (false, b"ALPH" | b"VP8 " | b"VP8L") | (true, b"VP8 ")
            )
        {
            return None;
        }
        match fourcc {
            b"ALPH" if alph.is_none() => alph = Some(body),
            b"VP8 " | b"VP8L" if stream.is_none() => {
                stream = Some((fourcc, body));
                if strict {
                    break;
                }
            }
            _ => {}
        }
    }
    let (fourcc, body) = stream?;
    let (w, h, lossy) = bitstream(fourcc, body)?;
    if (w, h) != (width, height) {
        return None;
    }
    let read_alph = lossy && if strict { alph.is_some() } else { alpha };
    let heap = if !lossy {
        if walk {
            webp_lossless::heap(body, width, height, false)?
        } else {
            u64::MAX
        }
    } else if read_alph {
        match alph {
            Some(_) if !walk => u64::MAX,
            Some(a) => alph_heap(a, width, height)?,
            None => 0,
        }
    } else {
        0
    };
    Some(Frame {
        width,
        height,
        lossy,
        alph: read_alph,
        data: body.len(),
        heap,
    })
}

/// The header of any size: for tests.
#[cfg(test)]
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    header_within(bytes, u64::MAX)
}

/// The header, from the RIFF chunks, or `None` if the file is not a WebP this decoder takes.
/// A lossless stream is walked for its heap only if the canvas is within `max_pixels`
/// (`Limits::image_pixels`); past it the heap counts as unbounded, and the size is still
/// known (for the pixel cap itself, pass 0).
pub(crate) fn header_within(bytes: &[u8], max_pixels: u64) -> Option<Header> {
    if !is_webp(bytes) {
        return None;
    }
    let body = &bytes[12..];
    let (fourcc, first) = chunks(body).next()?;
    let header = match fourcc {
        b"VP8 " | b"VP8L" => {
            let (width, height, lossy) = bitstream(fourcc, first)?;
            let walk = u64::from(width) * u64::from(height) <= max_pixels;
            Header {
                width,
                height,
                alpha: !lossy
                    && (u32::from_le_bytes(first.get(1..5)?.try_into().ok()?) >> 28) & 1 != 0,
                animated: false,
                frame: frame(&body[..8 + first.len()], width, height, false, false, walk)?,
            }
        }
        b"VP8X" => {
            let x = first.get(..10)?;
            let (alpha, animated) = (x[0] & 0x10 != 0, x[0] & 0x02 != 0);
            let (width, height) = (u24(&x[4..7]) + 1, u24(&x[7..10]) + 1);
            let walk = u64::from(width) * u64::from(height) <= max_pixels;
            let rest = &body[(8 + first.len() + (first.len() & 1)).min(body.len())..];
            let frame = if animated {
                // The first frame: offset and size, then its chunks. It must lie on the canvas.
                let (_, anmf) = chunks(rest).find(|(f, _)| *f == b"ANMF")?;
                let a = anmf.get(..16)?;
                let (x, y) = (u24(&a[0..3]) * 2, u24(&a[3..6]) * 2);
                let (w, h) = (u24(&a[6..9]) + 1, u24(&a[9..12]) + 1);
                if x + w > width || y + h > height {
                    return None;
                }
                frame(&anmf[16..], w, h, true, false, walk)?
            } else {
                frame(rest, width, height, false, alpha, walk)?
            };
            Header {
                width,
                height,
                alpha,
                animated,
                frame,
            }
        }
        _ => return None,
    };
    (header.width > 0 && header.height > 0).then_some(header)
}

/// Decode at 1/`div` into RGBA8. A still lossy image streams: its rows go through the box
/// filter as the decoder finishes them. Anything else decodes whole, then shrinks.
pub(crate) fn decode_scaled(bytes: &[u8], header: &Header, div: u32) -> Result<Vec<u8>, String> {
    if !header.streams() {
        let full = decode(bytes, header)?;
        if div == 1 {
            return Ok(full);
        }
        let mut shrink = Shrink::new(header, div);
        full.chunks_exact(4 * header.width as usize)
            .for_each(|row| shrink.row(row, 4));
        return Ok(shrink.out);
    }
    let mut decoder = decoder(bytes, header)?;
    let bpp = if header.alpha { 4 } else { 3 };
    let mut shrink = Shrink::new(header, div);
    decoder
        .read_image_rows(|_, rows| {
            rows.chunks_exact(bpp * header.width as usize)
                .for_each(|row| shrink.row(row, bpp));
        })
        .map_err(|e| format!("WebP: {e}"))?;
    let (w, h) = header.scaled(div);
    if shrink.out.len() != 4 * w as usize * h as usize {
        return Err("WebP: rows missing".into());
    }
    Ok(shrink.out)
}

/// The decoder, once its view of the file agrees with our header.
fn decoder<'a>(
    bytes: &'a [u8],
    header: &Header,
) -> Result<image_webp::WebPDecoder<Cursor<&'a [u8]>>, String> {
    let decoder =
        image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|e| format!("WebP: {e}"))?;
    let (w, h) = decoder.dimensions();
    if (w, h) != (header.width, header.height) || decoder.has_alpha() != header.alpha {
        return Err(format!("WebP: {w} x {h} does not match its header"));
    }
    Ok(decoder)
}

/// Decode at full size into RGBA8: the first frame of an animation. The output is allocated
/// once at its final size: an RGB image is decoded into its front and expanded in place.
fn decode(bytes: &[u8], header: &Header) -> Result<Vec<u8>, String> {
    let mut decoder = decoder(bytes, header)?;
    let px = header.pixels() as usize;
    let mut out = vec![0; 4 * px];
    let channels = if header.alpha { 4 } else { 3 };
    decoder
        .read_image(&mut out[..channels * px])
        .map_err(|e| format!("WebP: {e}"))?;
    drop(decoder);
    if channels == 3 {
        // Back to front, each pixel's source lies at or before its destination.
        for p in (0..px).rev() {
            out.copy_within(3 * p..3 * p + 3, 4 * p);
            out[4 * p + 3] = 255;
        }
    }
    Ok(out)
}

/// A box filter that shrinks RGB or RGBA rows by `div` as they come, into RGBA: each output
/// pixel is the mean of its `div` x `div` block (cut at the right and bottom edges), its colour
/// weighted by alpha so that transparent pixels lend none. Holds the output and one row of sums.
// TODO: the PNG row-wise decode (branch png-gif-scaled) brings a box filter too; keep one.
struct Shrink {
    width: usize,
    height: usize,
    div: usize,
    /// Source rows taken so far.
    y: usize,
    /// Per output pixel of the current output row: colour times alpha, and alpha.
    sums: Vec<u32>,
    out: Vec<u8>,
}

impl Shrink {
    fn new(header: &Header, div: u32) -> Self {
        let (w, h) = header.scaled(div);
        Self {
            width: header.width as usize,
            height: header.height as usize,
            div: div as usize,
            y: 0,
            sums: vec![0; 4 * w as usize],
            out: Vec::with_capacity(4 * w as usize * h as usize),
        }
    }

    /// The next source row, of `bpp` bytes per pixel (3 or 4). Rows past the height are dropped.
    fn row(&mut self, row: &[u8], bpp: usize) {
        if self.y == self.height {
            return;
        }
        let row = &row[..bpp * self.width];
        if self.div == 1 {
            // Full size: a copy.
            self.y += 1;
            if bpp == 4 {
                self.out.extend_from_slice(row);
            } else {
                for p in row.chunks_exact(3) {
                    self.out.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            return;
        }
        // One output pixel's block of the row at a time: no division per pixel.
        for (block, s) in row
            .chunks(bpp * self.div)
            .zip(self.sums.chunks_exact_mut(4))
        {
            for p in block.chunks_exact(bpp) {
                let a = if bpp == 4 { u32::from(p[3]) } else { 255 };
                s[0] += u32::from(p[0]) * a;
                s[1] += u32::from(p[1]) * a;
                s[2] += u32::from(p[2]) * a;
                s[3] += a;
            }
        }
        self.y += 1;
        if self.y.is_multiple_of(self.div) || self.y == self.height {
            let rows = (self.y - 1) % self.div + 1;
            for (ox, s) in self.sums.chunks_exact_mut(4).enumerate() {
                let n = (rows * self.div.min(self.width - ox * self.div)) as u32;
                let a = s[3];
                let colour = |c: u32| (c + a / 2).checked_div(a).map_or(0, |v| v as u8);
                self.out.extend([
                    colour(s[0]),
                    colour(s[1]),
                    colour(s[2]),
                    ((a + n / 2) / n) as u8,
                ]);
                s.fill(0);
            }
        }
    }
}
