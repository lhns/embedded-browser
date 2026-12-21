//! The page's `Net`: the simulator's `SimNet`, and with `--image-report` a census of the
//! image responses that pass through it (a measurement, docs/desktop.md "Images").
//!
//! The census sees what reaches the network, below the core's HTTP cache, so run it with
//! `--no-cache`. It classifies each response by its bytes, as the core will: a format the
//! core cannot decode, over `Limits::image_bytes`, a PNG or GIF over `Limits::image_pixels`
//! (only JPEG is decoded at a reduced size), or a network failure of an image URL. What the
//! core then turns into a placeholder for want of page budget is the core's count less these.

use std::collections::HashMap;

use embedded_browser::{
    Limits, Message, Net, NetError, ReqId, Request, Response, StreamEvent, StreamKind,
};
use embedded_browser_sim::net::SimNet;

pub struct DesktopNet {
    net: SimNet,
    census: Option<Census>,
}

impl DesktopNet {
    pub fn new(net: SimNet, census: Option<Census>) -> Self {
        Self { net, census }
    }

    pub fn census(&self) -> Option<&Census> {
        self.census.as_ref()
    }
}

impl Net for DesktopNet {
    fn fetch(&mut self, request: Request) -> ReqId {
        let url = request.url.clone();
        let id = self.net.fetch(request);
        if let Some(c) = self.census.as_mut() {
            c.urls.insert(id, url);
        }
        id
    }

    fn poll(&mut self) -> Option<(ReqId, Result<Response, NetError>)> {
        let next = self.net.poll()?;
        if let Some(c) = self.census.as_mut() {
            c.record(next.0, &next.1);
        }
        Some(next)
    }

    fn cancel(&mut self, id: ReqId) {
        self.net.cancel(id);
    }

    fn held_bytes(&self) -> usize {
        self.net.held_bytes()
    }

    fn open(&mut self, request: Request, kind: StreamKind) -> Option<ReqId> {
        self.net.open(request, kind)
    }

    fn send(&mut self, id: ReqId, message: Message) {
        self.net.send(id, message);
    }

    fn close(&mut self, id: ReqId, code: u16) {
        self.net.close(id, code);
    }

    fn poll_stream(&mut self) -> Option<(ReqId, StreamEvent)> {
        self.net.poll_stream()
    }
}

/// Image responses by what becomes of them.
#[derive(Default)]
pub struct Census {
    limits: Limits,
    urls: HashMap<ReqId, String>,
    /// Decodable and within the caps (the core may still placeholder them for budget).
    pub ok: usize,
    /// AVIF: the core has no decoder for it, so it is not counted in `ok`.
    pub avif: usize,
    pub over_bytes: usize,
    pub png_gif_over_pixels: usize,
    pub jpeg_over_pixels: usize,
    /// Errors and HTTP errors of URLs that look like images.
    pub failed: usize,
    /// Image responses (any kind above) and their body bytes, as received.
    pub responses: usize,
    pub bytes: usize,
}

impl Census {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    fn record(&mut self, id: ReqId, result: &Result<Response, NetError>) {
        let url = self.urls.remove(&id).unwrap_or_default();
        let r = match result {
            Ok(r) if (300..400).contains(&r.status) => {
                // A redirect hop: the core asks for the next one.
                return;
            }
            Ok(r) if r.status < 400 => r,
            _ => {
                if looks_like_image(&url) {
                    self.failed += 1;
                }
                return;
            }
        };
        let b = &r.body;
        let ctype = r
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.to_ascii_lowercase())
            .unwrap_or_default();
        let kind = Kind::of(b, &ctype);
        if kind != Kind::NotImage {
            self.responses += 1;
            self.bytes += b.len();
        }
        match kind {
            Kind::NotImage => {}
            Kind::Avif => self.avif += 1,
            _ if b.len() > self.limits.image_bytes => self.over_bytes += 1,
            Kind::Png | Kind::Gif
                if pixels(b, kind).is_some_and(|p| p > self.limits.image_pixels) =>
            {
                self.png_gif_over_pixels += 1;
            }
            // At 1/8 a JPEG still over the cap.
            Kind::Jpeg if pixels(b, kind).is_some_and(|p| p / 64 > self.limits.image_pixels) => {
                self.jpeg_over_pixels += 1;
            }
            _ => self.ok += 1,
        }
    }

    pub fn line(&self) -> String {
        format!(
            "images: decodable {} (placeholders for budget are the core's count less the caps below); \
             avif (undecodable) {}; over image_bytes {}; png/gif over image_pixels {}; \
             jpeg over image_pixels at 1/8 {}; network/HTTP failures {}; \
             image responses {}, {} bytes",
            self.ok,
            self.avif,
            self.over_bytes,
            self.png_gif_over_pixels,
            self.jpeg_over_pixels,
            self.failed,
            self.responses,
            self.bytes
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Png,
    Gif,
    Jpeg,
    Webp,
    Avif,
    Svg,
    NotImage,
}

impl Kind {
    fn of(b: &[u8], ctype: &str) -> Self {
        if b.starts_with(b"\x89PNG") {
            Self::Png
        } else if b.starts_with(b"GIF8") {
            Self::Gif
        } else if b.starts_with(b"\xff\xd8\xff") {
            Self::Jpeg
        } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
            Self::Webp
        } else if b
            .get(4..12)
            .is_some_and(|t| t == b"ftypavif" || t == b"ftypavis")
        {
            Self::Avif
        } else if ctype.starts_with("image/svg") {
            Self::Svg
        } else {
            Self::NotImage
        }
    }
}

fn looks_like_image(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".svg"]
        .iter()
        .any(|e| path.ends_with(e))
}

/// Width times height from the header.
fn pixels(b: &[u8], kind: Kind) -> Option<u64> {
    let be32 = |i: usize| {
        Some(u64::from(u32::from_be_bytes(
            b.get(i..i + 4)?.try_into().ok()?,
        )))
    };
    let le16 = |i: usize| {
        Some(u64::from(u16::from_le_bytes(
            b.get(i..i + 2)?.try_into().ok()?,
        )))
    };
    match kind {
        Kind::Png => Some(be32(16)? * be32(20)?),
        Kind::Gif => Some(le16(6)? * le16(8)?),
        Kind::Jpeg => {
            // The first start-of-frame marker.
            let mut i = 2;
            while i + 9 < b.len() {
                if b[i] != 0xff {
                    return None;
                }
                let marker = b[i + 1];
                let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
                if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
                    let h = u64::from(u16::from_be_bytes([b[i + 5], b[i + 6]]));
                    let w = u64::from(u16::from_be_bytes([b[i + 7], b[i + 8]]));
                    return Some(w * h);
                }
                i += 2 + len;
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b
    }

    #[test]
    fn responses_are_classified_as_the_core_would() {
        let limits = Limits {
            image_bytes: 1000,
            image_pixels: 100,
            ..Limits::default()
        };
        let mut c = Census::new(limits);
        let mut id = 0;
        let mut feed = |c: &mut Census, url: &str, r: Result<Response, NetError>| {
            id += 1;
            c.urls.insert(ReqId(id), url.into());
            c.record(ReqId(id), &r);
        };
        let ok = |b: Vec<u8>| Ok(Response::new("u", 200, b));
        feed(&mut c, "a.png", ok(png(5, 5)));
        feed(&mut c, "b.png", ok(png(50, 50)));
        let mut big = png(5, 5);
        big.resize(2000, 0);
        feed(&mut c, "c.png", ok(big));
        let mut webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        webp.resize(20, 0);
        feed(&mut c, "d", ok(webp));
        let mut avif = b"\0\0\0\x1cftypavif".to_vec();
        avif.resize(20, 0);
        feed(&mut c, "h.avif", ok(avif));
        feed(&mut c, "e.jpg", Err(NetError::Failed("x".into())));
        feed(&mut c, "f.css", Err(NetError::Failed("x".into())));
        feed(&mut c, "g.html", ok(b"<p>".to_vec()));
        assert_eq!(
            (c.ok, c.png_gif_over_pixels, c.over_bytes, c.avif, c.failed),
            (2, 1, 1, 1, 1)
        );
    }
}
