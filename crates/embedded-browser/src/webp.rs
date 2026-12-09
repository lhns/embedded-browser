//! WebP in the core (roadmap `eng-webp-images`): the header for the caps and the charge, and the
//! decode to the RGBA pixels Blitz takes through `NetHandler::pixels`, as for JPEG (ADR 0014).
//! `image-webp` decodes only at full size, so a WebP is shown whole or as a placeholder; an
//! animated one shows its first frame, like a GIF.
//!
//! The header comes from our own walk of the RIFF chunks, not from the decoder: the lossy
//! decoder sizes its planes from the VP8 frame header before it compares them with the canvas,
//! so a small canvas over a large VP8 frame would allocate unchecked. Such files have no header
//! and get a placeholder.

use std::io::Cursor;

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
    /// The frame's ALPH chunk (lossy only), and whether it is compressed (decoded through a
    /// lossless image).
    pub alph: Option<bool>,
    /// The VP8 or VP8L chunk's size: a lossy decode copies its partitions.
    pub data: usize,
}

impl Header {
    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// Heap the decode peaks at, besides the encoded bytes, from `image-webp` 0.2's allocations:
    /// our RGBA output, and the decoder's buffers live at the same time. Animated: the canvas
    /// and the first frame's own buffers. A counting allocator checks it (`image_tests`).
    pub fn decode_peak(&self) -> usize {
        // In u64: a canvas can be 2^24 pixels a side, and the targets are 32-bit.
        let px = self.pixels();
        let frame = &self.frame;
        let fpx = u64::from(frame.width) * u64::from(frame.height);
        // A lossy frame: Y, U and V planes padded to 16 x 16 macroblocks (384 B each), the
        // macroblock modes (with growth room), and the copied partitions.
        let mbs = u64::from(frame.width.div_ceil(16)) * u64::from(frame.height.div_ceil(16));
        let planes = 432 * mbs + frame.data as u64;
        // An alpha plane (1 B per pixel), decoded through a lossless RGBA image if compressed.
        let alpha = match frame.alph {
            Some(true) => 5 * fpx,
            Some(false) => fpx,
            None => 0,
        };
        let decode = if self.animated {
            // The canvas (RGBA), then the frame: RGB, or RGBA with or without an alpha plane
            // (decoded first, then held).
            let frame_peak = match (frame.lossy, frame.alph) {
                (true, None) => 3 * fpx + planes,
                (true, Some(_)) => (4 * fpx + planes + fpx).max(alpha),
                (false, _) => 4 * fpx,
            };
            4 * px + frame_peak
        } else if frame.lossy {
            // The planes stay while the alpha plane is decoded.
            planes + alpha
        } else if self.alpha {
            0
        } else {
            // Lossless without alpha decodes to RGBA, then copies RGB out.
            4 * px
        };
        // Fixed parts: the decoder, its tables; a lossless frame's Huffman groups and transform
        // images, which grow with the frame (measured up to 0.12 B per pixel).
        let tables = if frame.lossy { 0 } else { fpx / 4 + 16_384 };
        usize::try_from(4 * px + decode + tables + 16_384).unwrap_or(usize::MAX)
    }
}

pub(crate) fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
}

/// One chunk: its FourCC and payload (cut at the end of `bytes`).
fn chunks(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let head = bytes.get(i..i + 8)?;
        let size = u32::from_le_bytes(head[4..8].try_into().ok()?) as usize;
        let body = bytes.get(i + 8..)?;
        let body = &body[..size.min(body.len())];
        i = i.checked_add(8 + size + (size & 1))?;
        Some((&head[..4], body))
    })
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
            Some((w, h, true))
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

/// The frame whose chunks are `inner` (a still image's after VP8X, or an ANMF's payload after
/// its 16-byte frame header): its ALPH and its bitstream, which must be `width` x `height`.
/// In an animation frame the decoder takes the chunk after an ALPH as the bitstream whatever
/// its FourCC, so there (`strict`) the frame must be VP8L, VP8, or ALPH then VP8, nothing else
/// first. A still image's chunks are looked up by FourCC, so others may come between.
fn frame(inner: &[u8], width: u32, height: u32, strict: bool) -> Option<Frame> {
    let mut alph = None;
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
            b"ALPH" => alph = Some(body.first()? & 3 == 1),
            b"VP8 " | b"VP8L" => {
                let (w, h, lossy) = bitstream(fourcc, body)?;
                if (w, h) != (width, height) {
                    return None;
                }
                return Some(Frame {
                    width,
                    height,
                    lossy,
                    alph: alph.filter(|_| lossy),
                    data: body.len(),
                });
            }
            _ => {}
        }
    }
    None
}

/// The header, from the RIFF chunks, or `None` if the file is not a WebP this decoder takes.
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    if !is_webp(bytes) {
        return None;
    }
    let body = &bytes[12..];
    let (fourcc, first) = chunks(body).next()?;
    let header = match fourcc {
        b"VP8 " | b"VP8L" => {
            let (width, height, lossy) = bitstream(fourcc, first)?;
            Header {
                width,
                height,
                alpha: !lossy
                    && (u32::from_le_bytes(first.get(1..5)?.try_into().ok()?) >> 28) & 1 != 0,
                animated: false,
                frame: frame(&body[..8 + first.len()], width, height, false)?,
            }
        }
        b"VP8X" => {
            let x = first.get(..10)?;
            let (alpha, animated) = (x[0] & 0x10 != 0, x[0] & 0x02 != 0);
            let (width, height) = (u24(&x[4..7]) + 1, u24(&x[7..10]) + 1);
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
                frame(&anmf[16..], w, h, true)?
            } else {
                frame(rest, width, height, false)?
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

/// Decode at full size into RGBA8: the first frame of an animation. The output is allocated
/// once at its final size: an RGB image is decoded into its front and expanded in place.
pub(crate) fn decode(bytes: &[u8], header: &Header) -> Result<Vec<u8>, String> {
    let err = |e: image_webp::DecodingError| format!("WebP: {e}");
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(err)?;
    let (w, h) = decoder.dimensions();
    let px = w as usize * h as usize;
    if (w, h) != (header.width, header.height) || decoder.has_alpha() != header.alpha {
        return Err(format!("WebP: {w} x {h} does not match its header"));
    }
    let mut out = vec![0; 4 * px];
    let channels = if header.alpha { 4 } else { 3 };
    decoder.read_image(&mut out[..channels * px]).map_err(err)?;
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
