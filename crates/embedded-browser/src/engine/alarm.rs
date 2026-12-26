//! The board alarm's part of the measured check: the bytes a hard line or a fragmented PSRAM
//! block asks the page to give up (`Engine::alarm_cut`, read by `Engine::measure`).

use super::Engine;
use super::measured::MARGIN;
use crate::alloc::{Capability, HeapAlarm};
use crate::script::{LogLevel, LogLine};

/// Where a PSRAM block-line episode stands (`HeapAlarm::Fragmented`, with its largest block
/// below one strip): the strip cache is evicted first; if the block is still small the paint
/// is held, and at a settled reading while held the page gives up an eighth; if the block is
/// still small after that, the paint goes ahead. Once per page: a line that flaps would
/// otherwise take an eighth per episode. Back to `Clear` when the alarm no longer blocks only
/// if no cut was asked on this page.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Frag {
    /// No episode, or no paint has waited for it yet.
    #[default]
    Clear,
    /// A paint is held; the next settled reading cuts.
    Held,
    /// The cut is asked for (`frag_bytes`) and not yet taken by a check.
    Cut,
    /// The cut was taken (or too small to ask): paints go ahead, for the rest of the page.
    Released,
}

impl Engine {
    /// The bytes a cut should take for the alarm's hard line (0 when there is none, or a cut
    /// cannot help): a PSRAM line by its deficit, an internal line by its deficit if the page's
    /// internal bytes can reach it, else not at all.
    pub(super) fn alarm_cut(&mut self, internal: usize, real: usize, settled: bool) -> usize {
        let Some(alarm) = self.config.heap_alarm else {
            return 0;
        };
        let now = alarm();
        if std::mem::replace(&mut self.measured.alarm, now) != now && now != HeapAlarm::Ok {
            self.logs.push(LogLine::new(
                LogLevel::Warn,
                format!("heap alarm {now:?}: growth refused"),
            ));
        }
        if !self.measured.blocked() {
            self.measured.evicted = false;
            // A cut asked on this page stays its one cut.
            self.measured.frag = match self.measured.frag {
                Frag::Cut | Frag::Released => Frag::Released,
                Frag::Clear | Frag::Held => Frag::Clear,
            };
        }
        match now {
            HeapAlarm::Fragmented { .. } if self.measured.blocked() => {
                self.fragmented_cut(real, settled)
            }
            HeapAlarm::Hard {
                capability: Capability::Psram,
                deficit,
            } => deficit,
            HeapAlarm::Hard {
                capability: Capability::Internal,
                deficit,
            } => {
                if deficit <= internal {
                    deficit
                } else {
                    if !std::mem::replace(&mut self.measured.internal_logged, true) {
                        self.logs.push(LogLine::new(
                            LogLevel::Warn,
                            format!(
                                "internal RAM {} KB under its line, the page holds {} KB of it: not cut, growth refused",
                                deficit >> 10,
                                internal >> 10
                            ),
                        ));
                    }
                    0
                }
            }
            _ => 0,
        }
    }

    /// What a cut for the block line asks of the page: an eighth of its bytes, once, at the first
    /// settled reading while a paint is held. The ask stands until a check has taken it; at the
    /// next settled reading after that the block is still small, and the paint goes ahead (a
    /// cut frees bytes, not the largest block).
    fn fragmented_cut(&mut self, real: usize, settled: bool) -> usize {
        let h = &mut self.measured;
        match h.frag {
            Frag::Clear | Frag::Released => 0,
            Frag::Held if !settled => 0,
            Frag::Held => {
                h.frag_bytes = real / 8;
                // Too little for a check to act on: nothing to wait for.
                h.frag = if h.frag_bytes > MARGIN {
                    Frag::Cut
                } else {
                    Frag::Released
                };
                h.frag_bytes
            }
            Frag::Cut if settled && h.alarm_walked >= h.frag_bytes => {
                h.frag = Frag::Released;
                if !std::mem::replace(&mut h.frag_logged, true) {
                    self.logs.push(LogLine::new(
                        LogLevel::Warn,
                        "PSRAM's largest free block stays under one strip after a cut: paints go ahead",
                    ));
                }
                0
            }
            Frag::Cut => h.frag_bytes,
        }
    }
}
