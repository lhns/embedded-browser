//! Images: what one costs at each scale, how a batch of them shares the room, and the batch
//! the cut holds them in (docs/m1/streaming-and-images.md).

use blitz_traits::net::NetHandler;

use super::cut::CUT_WAIT_MS;
use super::{Engine, lock, measured};
use crate::cost::IMAGE_PIXEL;
use crate::net::Response;
use crate::webp;
use crate::{Limits, gif_scaled, jpeg, png_scaled};

/// An image held for the batch.
pub(super) struct Held {
    pub(super) url: String,
    pub(super) handler: Box<dyn NetHandler>,
    pub(super) response: Response,
    /// The holder's claim on the body's bytes.
    pub(super) guard: measured::Guard,
    /// The order it was requested in.
    pub(super) order: u64,
}

/// The most images planned together when the batch closes (`plan_batch`, at most
/// `4n(3n + 2)` fit checks of `n` steps each for `n` images), so a page of thousands of images
/// plans the first `BATCH` and takes the rest greedily.
const BATCH: usize = 64;

/// Whether a `<picture>`'s `<source type>` names an image this engine shows (`mime` in lower
/// case, without parameters): JPEG and WebP, decoded in `deliver`; PNG and GIF, which Blitz
/// decodes (`deliver` when they must shrink); SVG files through Blitz's usvg (feature `svg`).
/// A decoder added to `deliver` adds its type.
pub(super) fn image_type(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/webp" | "image/png" | "image/gif"
    ) || (cfg!(feature = "svg") && mime == "image/svg+xml")
}

pub(super) fn is_image(bytes: &[u8]) -> bool {
    const MAGIC: [&[u8]; 3] = [b"\x89PNG", b"\xff\xd8\xff", b"GIF8"];
    MAGIC.iter().any(|m| bytes.starts_with(m)) || webp::is_webp(bytes)
}

/// An image's header, read before anything is decoded or allocated.
#[derive(Clone, Copy)]
pub(super) enum Header {
    Jpeg(jpeg::Header),
    Webp(webp::Header),
    Png(png_scaled::Header),
    Gif(gif_scaled::Header),
}

impl Header {
    /// The header of a JPEG, WebP, PNG or GIF; `None` for anything else, or one that lies.
    pub(super) fn read(bytes: &[u8], limits: &Limits) -> Option<Header> {
        if jpeg::is_jpeg(bytes) {
            jpeg::header(bytes).map(Header::Jpeg)
        } else if webp::is_webp(bytes) {
            webp::header_within(bytes, limits.image_pixels).map(Header::Webp)
        } else if png_scaled::is_png(bytes) {
            png_scaled::header(bytes).map(Header::Png)
        } else if gif_scaled::is_gif(bytes) {
            gif_scaled::header(bytes).map(Header::Gif)
        } else {
            None
        }
    }

    /// The pixels a decode reads, at any scale: the source (a GIF's screen or first frame,
    /// whichever is larger).
    fn source_pixels(&self) -> u64 {
        match self {
            Header::Jpeg(h) => h.pixels(),
            Header::Webp(h) => h.pixels(),
            Header::Png(h) => h.pixels(),
            Header::Gif(h) => h.pixels().max(h.frame_pixels()),
        }
    }

    /// The output size at 1/`div`.
    pub(super) fn scaled(&self, div: u32) -> (u32, u32) {
        match self {
            Header::Jpeg(h) => h.scaled(div),
            Header::Webp(h) => h.scaled(div),
            Header::Png(h) => h.scaled(div),
            Header::Gif(h) => h.scaled(div),
        }
    }

    fn pixels_at(&self, div: u32) -> u64 {
        let (w, h) = self.scaled(div);
        u64::from(w) * u64::from(h)
    }

    /// The largest picture the decode holds at 1/`div`, for the pixel cap: the output, or for
    /// a WebP decoded whole its full size (`webp::Header::held_pixels`).
    fn held_pixels(&self, div: u32) -> u64 {
        match self {
            Header::Webp(h) => h.held_pixels(div),
            _ => self.pixels_at(div),
        }
    }

    /// Heap the image needs at its peak while it is decoded at 1/`div`, with `encoded` bytes:
    /// the raster's (`IMAGE_PIXEL` per output pixel), or the decode's with the encoded bytes if
    /// that is more (a progressive JPEG without chroma subsampling, a WebP with alpha or
    /// decoded whole, a 16-bit PNG at full size, an interlaced PNG or a GIF shrunk from its
    /// whole frame). An image fits at a scale if this is within the room.
    pub(super) fn peak(&self, encoded: usize, div: u32) -> usize {
        let peak = match self {
            Header::Jpeg(h) => h.decode_peak(div),
            Header::Webp(h) => h.decode_peak(div),
            Header::Png(h) => h.decode_peak(div),
            Header::Gif(h) => h.decode_peak(div),
        };
        self.held(div).max(encoded.saturating_add(peak))
    }

    /// Heap the image keeps once decoded, for the page's life: `IMAGE_PIXEL` per output pixel.
    /// The encoded body and the decoder's buffers are gone by then.
    pub(super) fn held(&self, div: u32) -> usize {
        let px = usize::try_from(self.pixels_at(div)).unwrap_or(usize::MAX);
        IMAGE_PIXEL.saturating_mul(px)
    }
}

/// What an image delivered at its smallest scale under the pixel cap needs, ignoring the room
/// left, as `(peak, held)`: the cut's reserve for the images it holds.
pub(crate) fn image_cost(bytes: &[u8], limits: &Limits) -> Option<(usize, usize)> {
    let header = Header::read(bytes, limits)?;
    let div = (SCALES.into_iter())
        .find(|&d| header.held_pixels(d) <= limits.image_pixels)
        .unwrap_or(8);
    Some((header.peak(bytes.len(), div), header.held(div)))
}

/// An image's `(peak, held)` bytes at 1/`div`, for tests.
#[cfg(test)]
pub(crate) fn image_figures(bytes: &[u8], limits: &Limits, div: u32) -> Option<(usize, usize)> {
    let header = Header::read(bytes, limits)?;
    Some((header.peak(bytes.len(), div), header.held(div)))
}

/// The room the cut keeps for held images, given their `(peak, held)`: decodes run one at a
/// time, so all the rasters they leave and the largest excess of a peak over its raster.
/// Saturating: a cost can be `usize::MAX` (a WebP canvas past the range).
pub(crate) fn held_reserve(costs: impl IntoIterator<Item = (usize, usize)>) -> usize {
    let (mut held, mut excess) = (0usize, 0usize);
    for (peak, raster) in costs {
        held = held.saturating_add(raster);
        excess = excess.max(peak.saturating_sub(raster));
    }
    held.saturating_add(excess)
}

/// A decode as the tests see it: the bytes it really held at its peak (the encoded body
/// included), the peak it was planned with, and the room that peak was checked against.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Decode {
    /// Which picture, for the failure message only.
    #[allow(dead_code)]
    pub kind: &'static str,
    #[allow(dead_code)]
    pub natural: (u32, u32),
    #[allow(dead_code)]
    pub div: u32,
    pub actual: usize,
    pub peak: usize,
    pub room: usize,
}

#[cfg(test)]
thread_local! {
    /// Images planned together and fit checks made by `plan_batch` on this thread, for the
    /// bound on its work.
    pub(crate) static PLANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static FITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// The decodes of this thread, for tests of their real peaks (`testalloc`).
    pub(crate) static DECODES: std::cell::RefCell<Vec<Decode>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The divisors, largest picture first.
pub(super) const SCALES: [u32; 4] = [1, 2, 4, 8];

/// The most source pixels an image may have, at any scale: a scaled decode still decodes
/// every source pixel, so this bounds its CPU time (ADR 0031). 16 Mi pixels: a 4000 x 4000
/// photo passes.
pub(crate) const SCALED_SOURCE_PIXELS: u64 = 16 << 20;

/// How an image is delivered: the divisor and its peak, or `None` for a placeholder.
#[cfg(test)]
pub(crate) fn image_plan(
    bytes: &[u8],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Option<(u32, usize)> {
    plan(bytes, limits, room, panel_width).map(|(_, div, peak, _)| (div, peak))
}

/// How an image is delivered: its header, the divisor, its peak (what must fit the room) and
/// its held bytes (what is charged after), or `None` for a placeholder (no choice at all, see
/// `choices`, or none that fits): the sharpest choice whose peak fits `room`.
pub(super) fn plan(
    bytes: &[u8],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Option<(Header, u32, usize, usize)> {
    let (header, choices) = choices(bytes, limits, panel_width)?;
    let c = choices.iter().rev().find(|c| c.peak <= room)?;
    Some((header, c.div, c.peak, c.held))
}

/// The least peak any of an image's choices needs, or `None` if it has none (the placeholder
/// at any room).
pub(crate) fn cheapest_peak(bytes: &[u8], limits: &Limits, panel_width: u16) -> Option<usize> {
    let (_, choices) = choices(bytes, limits, panel_width)?;
    choices.iter().map(|c| c.peak).min()
}

/// What an image costs at one divisor.
struct Choice {
    div: u32,
    peak: usize,
    held: usize,
}

/// The scales an image may take, least detailed first, with its header; `None` if it is over
/// `image_bytes` or `SCALED_SOURCE_PIXELS` or has no header. The one rule for `plan` and
/// `plan_batch`: within the pixel cap, and full size or no more detail than a
/// `panel_width`-wide display needs (the largest divisor whose width still covers it; the CSS
/// box is unknown here).
fn choices(bytes: &[u8], limits: &Limits, panel_width: u16) -> Option<(Header, Vec<Choice>)> {
    if bytes.len() > limits.image_bytes {
        return None;
    }
    let header = Header::read(bytes, limits)?;
    if header.source_pixels() > SCALED_SOURCE_PIXELS {
        return None;
    }
    let needed = SCALES[1..]
        .iter()
        .copied()
        .rfind(|&d| header.scaled(d).0 >= u32::from(panel_width))
        .unwrap_or(1);
    let choices = (SCALES.into_iter().rev())
        .filter(|&d| d == 1 || d >= needed)
        .filter(|&d| header.held_pixels(d) <= limits.image_pixels)
        .map(|div| Choice {
            div,
            peak: header.peak(bytes.len(), div),
            held: header.held(div),
        })
        .collect();
    Some((header, choices))
}

/// The scales of the images held for the batch, planned together within `room`, in request
/// order: for each, its divisor (`None` for a placeholder) and the room its peak was checked
/// against. Greedy, one photo could take the room and grey the rest.
///
/// Every image first gets its cheapest choice by peak, in order, while the whole still fits.
/// Then rounds walk the images in the same order, each moving to its next sharper choice that
/// keeps the whole fitting (skipping ones that do not), until a round moves nothing. So the
/// room is shared a level at a time, and at the end no image can be made sharper without the
/// whole passing the room. Equal images end at most one scale apart. A single image ends where
/// `plan` puts it.
///
/// An assignment fits if, for each shown image, the rasters of the shown ones before it, its
/// peak and the encoded bodies of all those after it (still waiting) are within `room`: the
/// decodes run one after another. Each fit check walks the images once; the first pass makes
/// at most 4 per image and each round at most 4 per image, and every round but the last moves
/// an image one of its at most 3 steps: at most `4n(3n + 2)` checks for `n` images. The caller
/// bounds `n` (`BATCH`).
pub(crate) fn plan_batch(
    bodies: &[&[u8]],
    limits: &Limits,
    room: usize,
    panel_width: u16,
) -> Vec<(Option<u32>, usize)> {
    let options: Vec<Vec<Choice>> = (bodies.iter())
        .map(|b| choices(b, limits, panel_width).map_or_else(Vec::new, |(_, c)| c))
        .collect();
    let mut after = vec![0usize; bodies.len()];
    for k in (0..bodies.len().saturating_sub(1)).rev() {
        after[k] = after[k + 1].saturating_add(bodies[k + 1].len());
    }
    // The room each image's peak meets, and whether the whole fits.
    let rooms = |pick: &[Option<usize>]| -> Option<Vec<usize>> {
        let mut held = 0usize;
        let mut out = Vec::with_capacity(pick.len());
        for (k, c) in pick.iter().enumerate() {
            let left = room.saturating_sub(held.saturating_add(after[k]));
            out.push(left);
            let Some(c) = c.map(|c| &options[k][c]) else {
                continue;
            };
            if c.peak > left {
                return None;
            }
            held = held.saturating_add(c.held);
        }
        Some(out)
    };
    let fits = |pick: &[Option<usize>]| {
        #[cfg(test)]
        FITS.with(|f| f.set(f.get() + 1));
        rooms(pick).is_some()
    };
    #[cfg(test)]
    PLANNED.with(|p| p.set(p.get() + bodies.len()));
    let mut pick: Vec<Option<usize>> = vec![None; bodies.len()];
    for k in 0..bodies.len() {
        let mut order: Vec<usize> = (0..options[k].len()).collect();
        // Ties go to the less detailed (stable sort, least detailed first).
        order.sort_by_key(|&c| options[k][c].peak);
        pick[k] = order.into_iter().find(|&c| {
            pick[k] = Some(c);
            fits(&pick)
        });
    }
    loop {
        let mut moved = false;
        for k in 0..bodies.len() {
            let Some(at) = pick[k] else { continue };
            for c in at + 1..options[k].len() {
                pick[k] = Some(c);
                if fits(&pick) {
                    moved = true;
                    break;
                }
                pick[k] = Some(at);
            }
        }
        if !moved {
            let rooms = rooms(&pick).unwrap_or_default();
            return (pick.iter().zip(&options).zip(rooms))
                .map(|((c, o), room)| (c.map(|c| o[c].div), room))
                .collect();
        }
    }
}

/// A 1x1 light grey PNG that stands in for an image over the caps.
pub(super) fn placeholder_image() -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&[0xd0, 0xd0, 0xd0], 1, 1, image::ExtendedColorType::Rgb8)
        .expect("encode placeholder");
    out
}

impl Engine {
    /// After the first cut, with the batch still open: held images that cannot fit the room the
    /// cut left even at their cheapest choice (beside the bodies kept before them, in request
    /// order) get the placeholder now, and their bodies go, instead of waiting for the batch.
    pub(super) fn drop_held_over_room(&mut self) {
        let limits = self.config.limits.clone();
        let room = (limits.page_heap).saturating_sub(
            self.ledger + self.css_reserve + self.js_held() + self.measured.held_elsewhere(),
        );
        let mut held = std::mem::take(&mut self.held);
        held.sort_by_key(|h| h.order);
        let mut kept = 0usize;
        for h in held {
            let cheapest = cheapest_peak(&h.response.body, &limits, self.config.width);
            if cheapest.is_some_and(|peak| kept.saturating_add(peak) <= room) {
                kept += h.response.body.len();
                self.held.push(h);
            } else {
                let Held {
                    url,
                    handler,
                    response,
                    guard,
                    order,
                } = h;
                self.held_waiting -= response.body.len();
                self.deliver_as(&url, handler, Ok(response), Some((None, room)), order);
                drop(guard);
            }
        }
    }

    /// Whether the image batch is open and due to close: the page was cut once, and every
    /// request made so far has answered or `CUT_WAIT_MS` passed since the first cut check.
    pub(super) fn image_batch_due(&self) -> bool {
        let Some(cut) = self.cut.as_ref().filter(|c| self.image_batch && c.styled) else {
            return false;
        };
        let idle = self.pending.is_empty() && lock(&self.queue).is_empty();
        idle || cut.since.is_some_and(|s| self.now_ms() - s >= CUT_WAIT_MS)
    }

    /// Deliver the images held so far in request order (document order for a parsed page),
    /// the first `BATCH` of them with their scales planned together within the room
    /// (`plan_batch`): greedy, one photo could take the room and grey the rest. The rest of a
    /// larger batch, and images that arrive later, are greedy.
    pub(super) fn close_image_batch(&mut self) {
        self.image_batch = false;
        let mut held = std::mem::take(&mut self.held);
        held.sort_by_key(|h| h.order);
        let rest = held.split_off(held.len().min(BATCH));
        let limits = &self.config.limits;
        // The plan counts its own bodies still waiting; the rest's wait beside every decode.
        let rest_bodies: usize = rest.iter().map(|h| h.response.body.len()).sum();
        let room = (limits.page_heap).saturating_sub(
            self.ledger
                + self.css_reserve
                + self.js_held()
                + self.measured.held_elsewhere()
                + rest_bodies,
        );
        let bodies: Vec<&[u8]> = held.iter().map(|h| &h.response.body[..]).collect();
        let plan = plan_batch(&bodies, limits, room, self.config.width);
        for (
            Held {
                url,
                handler,
                response,
                guard,
                order,
            },
            planned,
        ) in held.into_iter().zip(plan)
        {
            self.held_waiting -= response.body.len();
            self.deliver_as(&url, handler, Ok(response), Some(planned), order);
            drop(guard);
        }
        for Held {
            url,
            handler,
            response,
            guard,
            order,
        } in rest
        {
            self.held_waiting -= response.body.len();
            self.deliver(&url, handler, Ok(response), order);
            drop(guard);
        }
    }
}
