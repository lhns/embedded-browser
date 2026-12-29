//! JPEG in the core (ADR 0014): the header for the caps and the charge, and the decode to the
//! RGBA pixels Blitz takes through `NetHandler::pixels`. `image` has no JPEG codec here.

use crate::shrink::scaled;

/// What the frame header says, enough to bound the decode's memory.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Header {
    pub width: u32,
    pub height: u32,
    /// Progressive JPEGs keep every coefficient until the last scan.
    pub progressive: bool,
    /// 8x8 blocks over all components, padded to whole MCUs as the decoder allocates them.
    pub blocks: usize,
    /// Bytes per pixel of the decoder's output: 1 grey, 3 RGB, 4 CMYK.
    pub out_bytes: usize,
}

impl Header {
    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The output size at 1/`div` (1, 2, 4 or 8): DCT scaling rounds up.
    pub fn scaled(&self, div: u32) -> (u32, u32) {
        scaled(self.width, self.height, div)
    }

    /// Heap the decode peaks at, besides the encoded bytes: the decoded component planes (1 B
    /// per sample) and the output; a progressive frame's coefficients (2 B each) too. Then the
    /// output and its RGBA expansion, if the allocator cannot grow the buffer in place. At
    /// 1/`div` the planes and the output shrink; a progressive frame's coefficients do not.
    pub fn decode_peak(&self, div: u32) -> usize {
        let (w, h) = self.scaled(div);
        let px = w as usize * h as usize;
        let coefficients = if self.progressive {
            128 * self.blocks
        } else {
            0
        };
        let planes = 64 * self.blocks / (div * div) as usize;
        let decode = coefficients + planes + self.out_bytes * px;
        decode.max((self.out_bytes + 4) * px) + DECODER_FIXED
    }
}

/// The decoder's own parts whatever the size: Huffman and quantisation tables, component and
/// scan state. Measured with the counting allocator at 20 to 27 KB on 16 x 16 to 1280 x 853
/// pictures (`real_decode_peaks_stay_within_their_planned_peak_and_room`).
pub(crate) const DECODER_FIXED: usize = 32 << 10;

pub(crate) fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\xd8\xff")
}

/// The frame header (SOF), found by walking the marker segments before the first scan.
pub(crate) fn header(bytes: &[u8]) -> Option<Header> {
    let mut i = 2;
    loop {
        if *bytes.get(i)? != 0xff {
            return None;
        }
        // Fill bytes before a marker.
        while *bytes.get(i + 1)? == 0xff {
            i += 1;
        }
        let marker = bytes[i + 1];
        i += 2;
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let len = usize::from(u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?]));
        let seg = bytes.get(i + 2..i + len)?;
        // SOF0-15, except DHT (c4), JPG (c8) and DAC (cc).
        if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
            return frame(seg, matches!(marker, 0xc2 | 0xc6 | 0xca | 0xce));
        }
        if marker == 0xda {
            return None;
        }
        i += len;
    }
}

fn frame(seg: &[u8], progressive: bool) -> Option<Header> {
    let height = u32::from(u16::from_be_bytes([*seg.get(1)?, *seg.get(2)?]));
    let width = u32::from(u16::from_be_bytes([*seg.get(3)?, *seg.get(4)?]));
    let n = usize::from(*seg.get(5)?);
    let comps = seg.get(6..6 + 3 * n)?;
    let factors: Vec<(usize, usize)> = (comps.chunks(3))
        .map(|c| (usize::from(c[1] >> 4), usize::from(c[1] & 15)))
        .collect();
    let hmax = factors.iter().map(|f| f.0).max()?;
    let vmax = factors.iter().map(|f| f.1).max()?;
    if width == 0 || height == 0 || hmax == 0 || vmax == 0 {
        return None;
    }
    let mcu_x = (width as usize).div_ceil(8 * hmax);
    let mcu_y = (height as usize).div_ceil(8 * vmax);
    let blocks = factors.iter().map(|(h, v)| mcu_x * h * mcu_y * v).sum();
    let out_bytes = match n {
        1 => 1,
        3 => 3,
        4 => 4,
        _ => return None,
    };
    Some(Header {
        width,
        height,
        progressive,
        blocks,
        out_bytes,
    })
}

/// Decode at full size into RGBA8.
#[cfg(test)]
pub(crate) fn decode(bytes: &[u8], header: &Header) -> Result<Vec<u8>, String> {
    decode_scaled(bytes, header, 1).map(|(_, rgba)| rgba)
}

/// Decode at 1/`div` (1, 2, 4 or 8) of the size into RGBA8, with the output size: at most
/// `header.scaled(div)` (a very thin image can come out smaller on one axis, and the charge
/// holds). The decoder goes before the expansion, and with it a progressive frame's
/// coefficients; the expansion reuses the output buffer.
pub(crate) fn decode_scaled(
    bytes: &[u8],
    header: &Header,
    div: u32,
) -> Result<((u32, u32), Vec<u8>), String> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    let (mut w, mut h) = (header.width, header.height);
    if div > 1 {
        let (rw, rh) = header.scaled(div);
        // The decoder picks the smallest scale that gives at least this on one axis.
        let got = decoder
            .scale(rw as u16, rh as u16)
            .map_err(|e| e.to_string())?;
        (w, h) = (u32::from(got.0), u32::from(got.1));
        if w > rw || h > rh {
            return Err(format!("JPEG: scaled to {w} x {h}, over {rw} x {rh}"));
        }
    }
    let mut out = decoder.decode().map_err(|e| e.to_string())?;
    // The coefficients of a progressive frame go before the expansion moves the buffer.
    drop(decoder);
    let px = w as usize * h as usize;
    if px == 0 || out.len() % px != 0 {
        return Err(format!("JPEG: {} bytes for {px} pixels", out.len()));
    }
    let channels = out.len() / px;
    // Exact: `resize` alone may double the capacity (9 B per pixel while it moves, and 6
    // held for the image's life).
    // Fallible, as the other decoders' buffers (#184): a fragmented heap is a decode error.
    out.try_reserve_exact(4 * px - out.len())
        .map_err(|_| format!("JPEG: no memory for {px} pixels"))?;
    out.resize(4 * px, 0);
    // Back to front, each pixel's source lies at or before its destination.
    for p in (0..px).rev() {
        let s = p * channels;
        let rgba = match channels {
            1 => [out[s], out[s], out[s], 255],
            // 16-bit lossless grey, in native byte order: the high byte.
            2 => {
                let v = (u16::from_ne_bytes([out[s], out[s + 1]]) >> 8) as u8;
                [v, v, v, 255]
            }
            3 => [out[s], out[s + 1], out[s + 2], 255],
            // CMYK as the `image` crate converted this decoder's output (0.24).
            4 => {
                let k = 255 - u16::from(out[s + 3]);
                let c = |v: u8| ((255 - u16::from(v)) * k / 255) as u8;
                [c(out[s]), c(out[s + 1]), c(out[s + 2]), 255]
            }
            _ => return Err(format!("JPEG: {channels} bytes per pixel")),
        };
        out[4 * p..4 * p + 4].copy_from_slice(&rgba);
    }
    Ok(((w, h), out))
}
