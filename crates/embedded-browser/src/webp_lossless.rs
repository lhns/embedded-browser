//! What a lossless (VP8L) bitstream makes `image-webp` 0.2.5 allocate besides its output, read
//! before it decodes: the transforms' sub-images, the entropy image, and every Huffman table.
//! The table count comes from the entropy image's largest group index (up to 65 536 groups of
//! five tables), so a small file can ask for tens of MB; this parse finds it from the bits and
//! the charge includes it.
//!
//! It follows `image-webp`'s decoder step for step (`lossless/decoder/mod.rs` and `huffman.rs`)
//! up to the main image's pixels, which it does not decode. Where the decoder would fail or
//! panic (a secondary table over 4 096 entries trips an `assert!`), or the bits run out, this
//! returns `None` and the image is not decoded.

/// Distance codes 1 to 120 to (dx, dy), as in the format and the decoder.
#[rustfmt::skip]
const DISTANCE_MAP: [(i8, i8); 120] = [
    (0, 1),  (1, 0),  (1, 1),  (-1, 1), (0, 2),  (2, 0),  (1, 2),  (-1, 2),
    (2, 1),  (-2, 1), (2, 2),  (-2, 2), (0, 3),  (3, 0),  (1, 3),  (-1, 3),
    (3, 1),  (-3, 1), (2, 3),  (-2, 3), (3, 2),  (-3, 2), (0, 4),  (4, 0),
    (1, 4),  (-1, 4), (4, 1),  (-4, 1), (3, 3),  (-3, 3), (2, 4),  (-2, 4),
    (4, 2),  (-4, 2), (0, 5),  (3, 4),  (-3, 4), (4, 3),  (-4, 3), (5, 0),
    (1, 5),  (-1, 5), (5, 1),  (-5, 1), (2, 5),  (-2, 5), (5, 2),  (-5, 2),
    (4, 4),  (-4, 4), (3, 5),  (-3, 5), (5, 3),  (-5, 3), (0, 6),  (6, 0),
    (1, 6),  (-1, 6), (6, 1),  (-6, 1), (2, 6),  (-2, 6), (6, 2),  (-6, 2),
    (4, 5),  (-4, 5), (5, 4),  (-5, 4), (3, 6),  (-3, 6), (6, 3),  (-6, 3),
    (0, 7),  (7, 0),  (1, 7),  (-1, 7), (5, 5),  (-5, 5), (7, 1),  (-7, 1),
    (4, 6),  (-4, 6), (6, 4),  (-6, 4), (2, 7),  (-2, 7), (7, 2),  (-7, 2),
    (3, 7),  (-3, 7), (7, 3),  (-7, 3), (5, 6),  (-5, 6), (6, 5),  (-6, 5),
    (8, 0),  (4, 7),  (-4, 7), (7, 4),  (-7, 4), (8, 1),  (8, 2),  (6, 6),
    (-6, 6), (8, 3),  (5, 7),  (-5, 7), (7, 5),  (-7, 5), (8, 4),  (6, 7),
    (-6, 7), (7, 6),  (-7, 6), (8, 5),  (7, 7),  (-7, 7), (8, 6),  (8, 7),
];

const CODE_LENGTH_CODE_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];
const ALPHABET_SIZE: [u16; 5] = [256 + 24, 256, 256, 256, 40];
/// Pixels whose entropy image this parse will decode: 2^24 (a 16 MP image's is a sixteenth).
pub(crate) const MAX_PIXELS: u64 = 1 << 24;
/// One group's five trees in the decoder (`[HuffmanTree; 5]`, an enum over two `Vec`s), three
/// times over: its growing `Vec` doubles, and old and new buffers are both live while it moves.
const GROUP_BYTES: u64 = 3 * 5 * (2 * size_of::<Vec<u16>>() as u64 + 8);

/// The stream's bits, least significant first; `None` past the end, as the decoder fails.
struct Bits<'a> {
    data: &'a [u8],
    pos: u64,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(usize::try_from(self.pos / 8).ok()?)?;
        let b = (byte >> (self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(b))
    }

    fn read(&mut self, n: u8) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Some(v)
    }
}

/// A prefix code as the decoder builds it: canonical codes, read most significant bit first
/// (the decoder's bit-reversed table gives the same symbols), and what its tables take.
enum Tree {
    /// One symbol: no bits.
    Single(u16),
    Codes {
        /// Symbols sorted by code length, then value.
        sorted: Vec<u16>,
        /// Codes per length, 1 to 15.
        count: [u16; 16],
    },
}

impl Tree {
    fn read(&self, bits: &mut Bits) -> Option<u16> {
        let (sorted, count) = match self {
            Tree::Single(s) => return Some(*s),
            Tree::Codes { sorted, count } => (sorted, count),
        };
        let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
        for &n in &count[1..] {
            code |= bits.bit()?;
            let n = u32::from(n);
            if code < first + n {
                return sorted.get((index + code - first) as usize).copied();
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        None
    }

    fn is_single(&self) -> bool {
        matches!(self, Tree::Single(_))
    }
}

/// `HuffmanTree::next_codeword`.
fn next_codeword(codeword: u16, table_size: u16) -> u16 {
    if codeword == table_size - 1 {
        return codeword;
    }
    let adv = (u16::BITS - 1) - (codeword ^ (table_size - 1)).leading_zeros();
    let bit = 1 << adv;
    (codeword & (bit - 1)) | bit
}

/// `HuffmanTree::build_implicit`: the tree and its heap (both tables, the secondary at its
/// `Vec` capacity), or `None` where the decoder fails or panics.
#[allow(clippy::needless_range_loop)] // The decoder's loops, kept alike to check against it.
fn build(code_lengths: &[u16]) -> Option<(Tree, u64)> {
    let mut histogram = [0u16; 16];
    let mut num_symbols = 0;
    for &l in code_lengths {
        histogram[usize::from(l)] += 1;
        num_symbols += u32::from(l != 0);
    }
    match num_symbols {
        0 => return None,
        1 => {
            let s = code_lengths.iter().position(|&l| l != 0)? as u16;
            return Some((Tree::Single(s), 0));
        }
        _ => {}
    }
    let mut max_length = 15;
    while max_length > 1 && histogram[max_length] == 0 {
        max_length -= 1;
    }
    let mut used = 0u32;
    for &h in &histogram[1..max_length] {
        used = (used << 1) + u32::from(h);
    }
    used = (used << 1) + u32::from(histogram[max_length]);
    if used != 1 << max_length {
        return None;
    }
    let primary_bits = max_length.min(10);
    let primary_mask = (1u16 << primary_bits) - 1;
    let mut codeword = 0u16;
    for length in 1..=primary_bits {
        for _ in 0..histogram[length] {
            codeword = next_codeword(codeword, 1 << length);
        }
    }
    // The secondary table's length and capacity, as `resize` and `extend_from_within` grow it.
    let (mut len, mut cap) = (0usize, 0usize);
    let grow = |len: usize, cap: &mut usize| {
        if len > *cap {
            *cap = len.max(2 * *cap).max(4);
        }
    };
    if max_length > primary_bits {
        let (mut start, mut prefix) = (0usize, !0u16);
        for length in primary_bits + 1..=max_length {
            let size = 1usize << (length - primary_bits);
            for _ in 0..histogram[length] {
                if codeword & primary_mask != prefix {
                    prefix = codeword & primary_mask;
                    start = len;
                    len = start + size;
                    grow(len, &mut cap);
                }
                codeword = next_codeword(codeword, (1u32 << length) as u16);
            }
            if length < max_length && codeword & primary_mask == prefix {
                len += len - start;
                grow(len, &mut cap);
            }
        }
    }
    // The decoder asserts this.
    if len > 4096 {
        return None;
    }
    let mut sorted: Vec<u16> = (0..code_lengths.len() as u16)
        .filter(|&s| code_lengths[usize::from(s)] != 0)
        .collect();
    sorted.sort_by_key(|&s| code_lengths[usize::from(s)]);
    // The secondary table grows by doubling: half its capacity again while it moves.
    let bytes = 2 * (1u64 << primary_bits) + 3 * cap as u64;
    Some((
        Tree::Codes {
            sorted,
            count: histogram,
        },
        bytes,
    ))
}

/// `read_huffman_code`: one prefix code for `alphabet` symbols.
fn read_code(bits: &mut Bits, alphabet: u16) -> Option<(Tree, u64)> {
    if bits.read(1)? == 1 {
        let n = bits.read(1)? + 1;
        let first_8 = bits.read(1)? as u8;
        let zero = bits.read(1 + 7 * first_8)? as u16;
        if zero >= alphabet {
            return None;
        }
        if n == 1 {
            return Some((Tree::Single(zero), 0));
        }
        let one = bits.read(8)? as u16;
        if one >= alphabet {
            return None;
        }
        // Two codes of one bit, as the decoder's two-entry table: 0 is `zero`, 1 is `one`.
        let mut count = [0; 16];
        count[1] = 2;
        let sorted = vec![zero, one];
        return Some((Tree::Codes { sorted, count }, 4));
    }
    let mut cl_lengths = [0u16; 19];
    let n = 4 + bits.read(4)? as usize;
    for &i in &CODE_LENGTH_CODE_ORDER[..n] {
        cl_lengths[i] = bits.read(3)? as u16;
    }
    let (cl_tree, _) = build(&cl_lengths)?;
    let mut max_symbol = if bits.read(1)? == 1 {
        let n = 2 + 2 * bits.read(3)? as u8;
        let max_minus_two = bits.read(n)? as u16;
        if max_minus_two > alphabet - 2 {
            return None;
        }
        2 + max_minus_two
    } else {
        alphabet
    };
    let mut lengths = vec![0u16; usize::from(alphabet)];
    let (mut prev, mut symbol) = (8u16, 0u16);
    while symbol < alphabet {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        let len = cl_tree.read(bits)?;
        if len < 16 {
            lengths[usize::from(symbol)] = len;
            symbol += 1;
            if len != 0 {
                prev = len;
            }
        } else {
            let (extra, offset) = match len {
                16 => (2, 3),
                17 => (3, 3),
                18 => (7, 11),
                _ => return None,
            };
            let repeat = bits.read(extra)? as u16 + offset;
            if symbol + repeat > alphabet {
                return None;
            }
            let v = if len == 16 { prev } else { 0 };
            lengths[usize::from(symbol)..usize::from(symbol + repeat)].fill(v);
            symbol += repeat;
        }
    }
    build(&lengths)
}

fn subsample(size: u32, bits: u32) -> u32 {
    (size + (1 << bits) - 1) >> bits
}

/// `get_copy_distance`.
fn copy_distance(bits: &mut Bits, prefix: u16) -> Option<usize> {
    if prefix < 4 {
        return Some(usize::from(prefix) + 1);
    }
    let extra = ((prefix - 2) >> 1) as u8;
    let offset = (2 + (usize::from(prefix) & 1)) << extra;
    Some(offset + bits.read(extra)? as usize + 1)
}

/// The pixels of a sub-image (one group of codes): ARGB values when `values`, else only the
/// bits it takes. As the decoder: a copy at distance 1 does not enter the colour cache, nor
/// does a pixel read from it.
fn sub_image(
    bits: &mut Bits,
    width: u32,
    height: u32,
    cache_bits: Option<u32>,
    trees: &[Tree; 5],
    values: bool,
) -> Option<Vec<[u8; 4]>> {
    let n = width as usize * height as usize;
    let mut data = if values {
        vec![[0u8; 4]; n]
    } else {
        Vec::new()
    };
    let mut cache = cache_bits.map(|b| (b, vec![[0u8; 4]; 1 << b]));
    let insert = |cache: &mut Option<(u32, Vec<[u8; 4]>)>, [r, g, b, a]: [u8; 4]| {
        if let Some((bits, c)) = cache {
            let argb = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b) | u32::from(a) << 24;
            c[(0x1e35_a7bd_u32.wrapping_mul(argb) >> (32 - *bits)) as usize] = [r, g, b, a];
        }
    };
    if trees[..4].iter().all(Tree::is_single) {
        let green = trees[0].read(bits)?;
        if green < 256 {
            // The whole image is this pixel, and no bits.
            let px = [
                trees[1].read(bits)? as u8,
                green as u8,
                trees[2].read(bits)? as u8,
                trees[3].read(bits)? as u8,
            ];
            data.fill(px);
            return Some(data);
        }
    }
    let mut index = 0;
    while index < n {
        let code = trees[0].read(bits)?;
        if code < 256 {
            let px = [
                trees[1].read(bits)? as u8,
                code as u8,
                trees[2].read(bits)? as u8,
                trees[3].read(bits)? as u8,
            ];
            if values {
                data[index] = px;
                insert(&mut cache, px);
            }
            index += 1;
        } else if code < 256 + 24 {
            let length = copy_distance(bits, code - 256)?;
            let dist_symbol = trees[4].read(bits)?;
            let dist_code = copy_distance(bits, dist_symbol)?;
            let dist = if dist_code > 120 {
                dist_code - 120
            } else {
                let (dx, dy) = DISTANCE_MAP[dist_code - 1];
                let d = i64::from(dx) + i64::from(dy) * i64::from(width);
                d.max(1) as usize
            };
            if index < dist || n - index < length {
                return None;
            }
            if values {
                for i in index..index + length {
                    data[i] = data[i - dist];
                    if dist != 1 {
                        insert(&mut cache, data[i]);
                    }
                }
            }
            index += length;
        } else {
            let (_, c) = cache.as_ref()?;
            let px = *c.get(usize::from(code - 280))?;
            if values {
                data[index] = px;
            }
            index += 1;
        }
    }
    Some(data)
}

/// A sub-image (a transform's data or the entropy image): its colour cache, its one group of
/// codes, its pixels. Returns the pixels (if `values`) and the heap it held at its peak.
fn image_stream(
    bits: &mut Bits,
    width: u32,
    height: u32,
    values: bool,
) -> Option<(Vec<[u8; 4]>, u64)> {
    let cache_bits = cache_bits(bits)?;
    let (trees, bytes) = group(bits, cache_bits)?;
    let data = sub_image(bits, width, height, cache_bits, &trees, values)?;
    let held = bytes + cache_bits.map_or(0, |b| 4 << b) + 4 * u64::from(width) * u64::from(height);
    Some((data, held))
}

fn cache_bits(bits: &mut Bits) -> Option<Option<u32>> {
    if bits.read(1)? == 0 {
        return Some(None);
    }
    let b = bits.read(4)?;
    (1..=11).contains(&b).then_some(Some(b))
}

/// One group's five codes and their tables.
fn group(bits: &mut Bits, cache_bits: Option<u32>) -> Option<([Tree; 5], u64)> {
    let mut bytes = 0;
    let mut tree = |j: usize| -> Option<Tree> {
        let extra = if j == 0 {
            cache_bits.map_or(0, |b| 1 << b)
        } else {
            0
        };
        let (t, b) = read_code(bits, ALPHABET_SIZE[j] + extra)?;
        bytes += b;
        Some(t)
    };
    let trees = [tree(0)?, tree(1)?, tree(2)?, tree(3)?, tree(4)?];
    Some((trees, bytes))
}

/// Heap the decoder holds for a VP8L stream of `width` x `height` besides its RGBA output:
/// transform data, the entropy image, colour caches and every Huffman table, with the
/// sub-images' own as if all were live at once. `implicit`: an ALPH chunk's stream, with no
/// header. `None`: the decoder would fail or panic, or the image is too large to check.
pub(crate) fn heap(data: &[u8], width: u32, height: u32, implicit: bool) -> Option<u64> {
    if u64::from(width) * u64::from(height) > MAX_PIXELS || width == 0 || height == 0 {
        return None;
    }
    let mut bits = Bits { data, pos: 0 };
    if !implicit {
        if bits.read(8)? != 0x2f || bits.read(14)? + 1 != width || bits.read(14)? + 1 != height {
            return None;
        }
        bits.read(1)?;
        if bits.read(3)? != 0 {
            return None;
        }
    }
    let mut held = 16_384u64;
    let mut seen = [false; 4];
    let mut xsize = width;
    while bits.read(1)? == 1 {
        let kind = bits.read(2)? as usize;
        if std::mem::replace(&mut seen[kind], true) {
            return None;
        }
        match kind {
            0 | 1 => {
                let size_bits = bits.read(3)? + 2;
                let (w, h) = (subsample(xsize, size_bits), subsample(height, size_bits));
                held += image_stream(&mut bits, w, h, false)?.1;
            }
            2 => {}
            _ => {
                let colors = bits.read(8)? + 1;
                held += image_stream(&mut bits, colors, 1, false)?.1;
                let shift = match colors {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                xsize = subsample(xsize, shift);
            }
        }
    }
    // The main image: its colour cache, the entropy image, then every group's codes.
    let cache = cache_bits(&mut bits)?;
    held += cache.map_or(0, |b| 4 << b);
    let mut groups = 1u64;
    if bits.read(1)? == 1 {
        let hb = bits.read(3)? + 2;
        let (w, h) = (subsample(xsize, hb), subsample(height, hb));
        let (pixels, sub) = image_stream(&mut bits, w, h, true)?;
        // The decoder keeps a u16 per entropy pixel.
        held += sub + 2 * u64::from(w) * u64::from(h);
        let max = pixels
            .iter()
            .map(|p| u16::from(p[0]) << 8 | u16::from(p[1]))
            .max()?;
        groups = u64::from(max) + 1;
    }
    for _ in 0..groups {
        held += GROUP_BYTES + group(&mut bits, cache)?.1;
    }
    Some(held)
}
