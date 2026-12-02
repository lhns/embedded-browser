//! The `text/event-stream` parser (docs/js/j2-design.md, section 6): engine-free, fed the
//! body in pieces that may end anywhere (inside a UTF-8 sequence, between CR and LF).

/// What the parser found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item {
    /// A dispatched event. `kind` is `message` when the stream named none; `id` is the
    /// stream's last event id at that point.
    Event {
        kind: String,
        data: String,
        id: String,
    },
    /// A `retry:` field: the reconnection delay in ms.
    Retry(u64),
}

#[derive(Default)]
pub(crate) struct Parser {
    /// Bytes of the line being read.
    line: Vec<u8>,
    /// The last byte fed was a CR: a following LF belongs to it.
    after_cr: bool,
    /// Nothing was fed yet: a leading BOM is dropped.
    started: bool,
    /// The first bytes, until they are known not to be a BOM.
    head: Vec<u8>,
    kind: String,
    data: String,
    has_data: bool,
    /// The last event id, kept across events (and reconnects).
    pub id: String,
}

impl Parser {
    /// Feeds body bytes; returns the events and `retry` fields they completed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Item> {
        if self.started {
            return self.lines(bytes);
        }
        // A leading BOM is dropped, though it may arrive in pieces.
        const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        self.head.extend_from_slice(bytes);
        if self.head.len() < 3 && BOM.starts_with(&self.head) {
            return Vec::new();
        }
        self.started = true;
        let head = std::mem::take(&mut self.head);
        self.lines(head.strip_prefix(BOM).unwrap_or(&head))
    }

    fn lines(&mut self, bytes: &[u8]) -> Vec<Item> {
        let mut out = Vec::new();
        for &b in bytes {
            match b {
                b'\n' if self.after_cr => self.after_cr = false,
                b'\r' | b'\n' => {
                    self.after_cr = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    self.process(&line, &mut out);
                }
                _ => {
                    self.after_cr = false;
                    self.line.push(b);
                }
            }
        }
        out
    }

    /// A new connection: a half-read line and event are dropped, the last id stays.
    pub fn reset(&mut self) {
        self.line.clear();
        self.after_cr = false;
        self.started = false;
        self.head.clear();
        self.kind.clear();
        self.data.clear();
        self.has_data = false;
    }

    fn process(&mut self, line: &[u8], out: &mut Vec<Item>) {
        if line.is_empty() {
            if self.has_data {
                if self.data.ends_with('\n') {
                    self.data.pop();
                }
                let kind = if self.kind.is_empty() {
                    "message".to_owned()
                } else {
                    std::mem::take(&mut self.kind)
                };
                out.push(Item::Event {
                    kind,
                    data: std::mem::take(&mut self.data),
                    id: self.id.clone(),
                });
            }
            self.kind.clear();
            self.data.clear();
            self.has_data = false;
            return;
        }
        if line[0] == b':' {
            return;
        }
        let (name, value) = match line.iter().position(|&b| b == b':') {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
            }
            None => (line, &[][..]),
        };
        let value = String::from_utf8_lossy(value);
        match name {
            b"event" => self.kind = value.into_owned(),
            b"data" => {
                self.data.push_str(&value);
                self.data.push('\n');
                self.has_data = true;
            }
            b"id" if !value.contains('\0') => self.id = value.into_owned(),
            b"retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                if let Ok(ms) = value.parse() {
                    out.push(Item::Retry(ms));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str, data: &str, id: &str) -> Item {
        Item::Event {
            kind: kind.into(),
            data: data.into(),
            id: id.into(),
        }
    }

    #[test]
    fn events_fields_and_comments() {
        let mut p = Parser::default();
        let out = p.feed(b": hi\ndata: a\ndata: b\n\nevent: state\nid: 7\ndata:{\"x\":1}\n\n");
        assert_eq!(
            out,
            [ev("message", "a\nb", ""), ev("state", "{\"x\":1}", "7")]
        );
        assert_eq!(p.id, "7");
        // The id stays for later events.
        assert_eq!(p.feed(b"data: c\n\n"), [ev("message", "c", "7")]);
    }

    #[test]
    fn retry_and_odd_fields() {
        let mut p = Parser::default();
        let out = p.feed(b"retry: 1500\nretry: x\nfoo: bar\ndata\n\nid: a\0b\n\n");
        assert_eq!(out, [Item::Retry(1500), ev("message", "", "")]);
    }

    #[test]
    fn line_ends_are_cr_lf_or_crlf_and_may_split() {
        let mut p = Parser::default();
        let mut out = p.feed(b"data: 1\r");
        out.extend(p.feed(b"\n\r"));
        out.extend(p.feed(b"\ndata: 2\r\r"));
        out.extend(p.feed(b"data: 3\n\n"));
        assert_eq!(
            out,
            [
                ev("message", "1", ""),
                ev("message", "2", ""),
                ev("message", "3", "")
            ]
        );
    }

    #[test]
    fn a_character_split_across_chunks_stays_whole() {
        let mut p = Parser::default();
        let s = "data: h\u{e9}llo \u{20ac}\n\n".as_bytes();
        let mut out = Vec::new();
        for b in s.chunks(1) {
            out.extend(p.feed(b));
        }
        assert_eq!(out, [ev("message", "h\u{e9}llo \u{20ac}", "")]);
    }

    #[test]
    fn a_bom_is_dropped_once_and_an_unfinished_event_is_not_dispatched() {
        let mut p = Parser::default();
        let mut out = p.feed(b"\xEF\xBB");
        out.extend(p.feed(b"\xBFdata: a\n\ndata: b\n"));
        assert_eq!(out, [ev("message", "a", "")]);
        p.reset();
        // The connection ended mid-event; the next one starts clean, with the id kept.
        assert_eq!(p.feed(b"data: c\n\n"), [ev("message", "c", "")]);
    }
}
