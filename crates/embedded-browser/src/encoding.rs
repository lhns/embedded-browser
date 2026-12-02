//! `Content-Encoding` decoding (gzip, deflate) for every [`Net`](crate::Net) adapter.
//!
//! Adapters pass the body as received plus the `Content-Encoding` header; [`decode`] runs
//! once, below the HTTP cache, so the cache stores the decoded body. The output is capped
//! at the request's `max_bytes` while it is produced, so a zip bomb never grows past it.

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use crate::net::NetError;

/// What we ask for: the encodings [`decode`] handles.
pub(crate) const ACCEPT_ENCODING: &str = "gzip, deflate";

/// Decode `body` as `encoding` (a `Content-Encoding` value), to at most `max` bytes. With
/// `truncate` (`Request::truncate`, documents)
/// output past `max` is dropped and the flag returned is set. `input_cut` says the adapter
/// stopped reading `body` at its limit: the output so far is then what there is, and the
/// flag is set unless the stream turned out complete.
pub(crate) fn decode(
    encoding: &str,
    body: &[u8],
    max: usize,
    truncate: bool,
    input_cut: bool,
) -> Result<(Vec<u8>, bool), NetError> {
    let encoding = encoding.trim();
    let (input, zlib) =
        if encoding.eq_ignore_ascii_case("gzip") || encoding.eq_ignore_ascii_case("x-gzip") {
            let start = gzip_header_len(body).ok_or_else(|| bad("gzip header"))?;
            (&body[start..], false)
        } else if encoding.eq_ignore_ascii_case("deflate") {
            // HTTP "deflate" is the zlib format; some servers send raw deflate instead.
            (body, looks_zlib(body))
        } else if encoding.is_empty() || encoding.eq_ignore_ascii_case("identity") {
            return if body.len() <= max {
                Ok((body.to_vec(), input_cut))
            } else if truncate {
                Ok((body[..max].to_vec(), true))
            } else {
                Err(NetError::TooLarge)
            };
        } else {
            return Err(NetError::Unsupported(format!(
                "content-encoding {encoding}"
            )));
        };
    let (mut out, status) = inflate(input, zlib, max);
    match status {
        TINFLStatus::Done => Ok((out, false)),
        TINFLStatus::HasMoreOutput if truncate => Ok((out, true)),
        TINFLStatus::HasMoreOutput => Err(NetError::TooLarge),
        // The input ended inside the stream: what was decoded is what there is.
        TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput if input_cut => {
            out.shrink_to_fit();
            Ok((out, true))
        }
        s => Err(bad(&format!("{s:?}"))),
    }
}

/// Inflate `input` to at most `max` bytes. Unlike `miniz_oxide`'s `decompress_to_vec_*`, the
/// output of a failed run is only what was decoded (theirs is padded with zeros): `Done`,
/// `HasMoreOutput` (past `max`) or the failure, with the bytes up to it.
fn inflate(mut input: &[u8], zlib: bool, max: usize) -> (Vec<u8>, TINFLStatus) {
    let mut flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    if zlib {
        flags |= inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    }
    let mut out = vec![0u8; input.len().saturating_mul(2).min(max)];
    let mut state = Box::<DecompressorOxide>::default();
    let mut pos = 0;
    loop {
        let (status, used, wrote) = decompress(&mut state, input, &mut out, pos, flags);
        pos += wrote;
        if status == TINFLStatus::HasMoreOutput && out.len() < max {
            input = input.get(used..).unwrap_or_default();
            out.resize(out.len().saturating_mul(2).min(max), 0);
        } else {
            out.truncate(pos);
            return (out, status);
        }
    }
}

/// Whether `b` starts with a zlib header (RFC 1950): deflate, and a valid check value.
fn looks_zlib(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] & 0x0f == 8 && (u16::from(b[0]) << 8 | u16::from(b[1])) % 31 == 0
}

fn bad(what: &str) -> NetError {
    NetError::Decode(format!("bad content-encoding body: {what}"))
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
