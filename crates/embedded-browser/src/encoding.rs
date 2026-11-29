//! `Content-Encoding` decoding (gzip, deflate) for every [`Net`](crate::Net) adapter.
//!
//! Adapters pass the body as received plus the `Content-Encoding` header; [`decode`] runs
//! once, below the HTTP cache, so the cache stores the decoded body. The output is capped
//! at the request's `max_bytes` while it is produced, so a zip bomb never grows past it.

use miniz_oxide::inflate::{
    DecompressError, TINFLStatus, decompress_to_vec_with_limit, decompress_to_vec_zlib_with_limit,
};

use crate::net::NetError;

/// What we ask for: the encodings [`decode`] handles.
pub(crate) const ACCEPT_ENCODING: &str = "gzip, deflate";

/// Decode `body` as `encoding` (a `Content-Encoding` value), to at most `max` bytes.
pub(crate) fn decode(encoding: &str, body: &[u8], max: usize) -> Result<Vec<u8>, NetError> {
    let encoding = encoding.trim();
    let out = if encoding.eq_ignore_ascii_case("gzip") || encoding.eq_ignore_ascii_case("x-gzip") {
        let start = gzip_header_len(body).ok_or_else(|| bad("gzip header"))?;
        decompress_to_vec_with_limit(&body[start..], max)
    } else if encoding.eq_ignore_ascii_case("deflate") {
        // HTTP "deflate" is the zlib format; some servers send raw deflate instead.
        match decompress_to_vec_zlib_with_limit(body, max) {
            Err(e) if e.status != TINFLStatus::HasMoreOutput => {
                decompress_to_vec_with_limit(body, max)
            }
            r => r,
        }
    } else if encoding.is_empty() || encoding.eq_ignore_ascii_case("identity") {
        return if body.len() > max {
            Err(NetError::TooLarge)
        } else {
            Ok(body.to_vec())
        };
    } else {
        return Err(NetError::Unsupported(format!(
            "content-encoding {encoding}"
        )));
    };
    out.map_err(|e: DecompressError| match e.status {
        TINFLStatus::HasMoreOutput => NetError::TooLarge,
        s => bad(&format!("{s:?}")),
    })
}

fn bad(what: &str) -> NetError {
    NetError::Failed(format!("bad content-encoding body: {what}"))
}

/// Length of the gzip member header (RFC 1952), or none if it is malformed. The trailer
/// (CRC, size) is not checked: TLS or the transport covers integrity.
fn gzip_header_len(b: &[u8]) -> Option<usize> {
    if b.len() < 10 || b[0] != 0x1f || b[1] != 0x8b || b[2] != 8 {
        return None;
    }
    let flags = b[3];
    let mut pos = 10;
    if flags & 4 != 0 {
        let n = u16::from_le_bytes([*b.get(pos)?, *b.get(pos + 1)?]);
        pos += 2 + usize::from(n);
    }
    for bit in [8, 16] {
        // File name, comment: zero-terminated.
        if flags & bit != 0 {
            pos += b.get(pos..)?.iter().position(|&c| c == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        pos += 2;
    }
    (pos <= b.len()).then_some(pos)
}
