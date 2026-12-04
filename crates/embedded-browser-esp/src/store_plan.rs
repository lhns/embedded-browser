//! Which volumes make the store's tiers and how big each cap is (ADR 0024). No ESP-IDF types, so
//! it builds and tests on the host (`rustc --edition 2024 --test store_plan.rs`, run by CI;
//! the crate itself builds only for the ESP targets). The mounting is `store.rs`'s, behind
//! [`Mounter`].

/// A FAT volume's size, from `esp_vfs_fat_info`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

/// The SD card as the mounter found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub space: Space,
    /// Bytes already in the store's folder: the cap counts them as the store's own, so it does
    /// not shrink with every boot.
    pub in_store: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sd,
    Flash,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Sd => "sd",
            Kind::Flash => "flash",
        }
    }
}

/// A tier to open, in order of preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Planned {
    pub kind: Kind,
    pub cap: u64,
    /// What a file is rounded up to on the volume, for the store's count against the cap.
    pub cluster: u64,
}

/// The flash partition's cluster: `allocation_unit_size` at the mount (`store.rs`).
pub const FLASH_CLUSTER: u64 = 4096;

/// A card's cluster, guessed from its size as the usual formatters do (4 KB to 8 GB, then 8 KB,
/// 16 KB, 32 KB): the volume's own is not read. Too small a guess costs a write that fails
/// for room (`Full`, the store evicts), too large only some of the cap.
pub fn sd_cluster(total: u64) -> u64 {
    match total >> 30 {
        0..=8 => 4096,
        9..=16 => 8192,
        17..=32 => 16384,
        _ => 32768,
    }
}

/// The card's cap at most (the browser's store is a cache, not a backup).
pub const SD_CAP_MAX: u64 = 256 << 20;
/// A card with less room than this is left alone.
pub const MIN_CAP: u64 = 1 << 20;

/// Half of what the card has free, plus what the store already holds there; at most
/// [`SD_CAP_MAX`].
pub fn sd_cap(card: Card) -> u64 {
    (card.space.free.saturating_add(card.in_store) / 2).min(SD_CAP_MAX)
}

/// The partition's FAT less an eighth: the cap counts file sizes, FAT allocates whole clusters
/// (4 KB), and the wear levelling keeps spare sectors.
pub fn flash_cap(space: Space) -> u64 {
    space.total / 8 * 7
}

pub trait Mounter {
    /// `None`: the board has no SD slot. `Some(Err)`: no card, or it did not mount. A card
    /// that has data is never formatted.
    fn sd(&mut self) -> Option<Result<Card, String>>;
    /// The flash partition's FAT, formatted if it has no file system.
    fn flash(&mut self) -> Result<Space, String>;
}

/// Mounts the volumes, SD first, and returns the tiers that came up. `log` gets one line for
/// each tier or reason it is missing (`eb: store: ...`). Empty if nothing mounts: the browser
/// then runs without a store.
pub fn plan(m: &mut impl Mounter, log: &mut impl FnMut(String)) -> Vec<Planned> {
    let mut tiers = Vec::new();
    match m.sd() {
        None => log("eb: store: no SD slot on this board".into()),
        Some(Err(e)) => log(format!("eb: store: sd: {e}")),
        Some(Ok(card)) => {
            let cap = sd_cap(card);
            if cap < MIN_CAP {
                log(format!(
                    "eb: store: sd: only {} bytes free, left alone",
                    card.space.free
                ));
            } else {
                tiers.push(Planned {
                    kind: Kind::Sd,
                    cap,
                    cluster: sd_cluster(card.space.total),
                });
            }
        }
    }
    match m.flash() {
        Ok(space) => tiers.push(Planned {
            kind: Kind::Flash,
            cap: flash_cap(space),
            cluster: FLASH_CLUSTER,
        }),
        Err(e) => log(format!("eb: store: flash: {e}")),
    }
    for t in &tiers {
        log(format!("eb: store: {} cap {} bytes", t.kind.name(), t.cap));
    }
    if tiers.is_empty() {
        log("eb: store: none, running without".into());
    }
    tiers
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        sd: Option<Result<Card, String>>,
        flash: Result<Space, String>,
    }

    impl Mounter for Fake {
        fn sd(&mut self) -> Option<Result<Card, String>> {
            self.sd.clone()
        }
        fn flash(&mut self) -> Result<Space, String> {
            self.flash.clone()
        }
    }

    const FLASH: Space = Space {
        total: 4_000_000,
        free: 3_900_000,
    };

    fn card(free: u64, in_store: u64) -> Card {
        Card {
            space: Space {
                total: 32 << 30,
                free,
            },
            in_store,
        }
    }

    fn run(
        sd: Option<Result<Card, String>>,
        flash: Result<Space, String>,
    ) -> (Vec<Planned>, String) {
        let mut lines = Vec::new();
        let t = plan(&mut Fake { sd, flash }, &mut |l| lines.push(l));
        (t, lines.join("\n"))
    }

    #[test]
    fn a_card_that_mounts_is_first_and_flash_second() {
        let (t, log) = run(Some(Ok(card(1 << 30, 0))), Ok(FLASH));
        assert_eq!(
            t,
            [
                Planned {
                    kind: Kind::Sd,
                    cap: SD_CAP_MAX,
                    cluster: 16384,
                },
                Planned {
                    kind: Kind::Flash,
                    cap: 3_500_000,
                    cluster: FLASH_CLUSTER,
                },
            ]
        );
        assert!(log.contains("eb: store: sd cap 268435456 bytes"));
        assert!(log.contains("eb: store: flash cap 3500000 bytes"));
    }

    #[test]
    fn no_card_or_a_mount_error_leaves_flash() {
        let (t, log) = run(Some(Err("no card (0x107)".into())), Ok(FLASH));
        assert_eq!(t.iter().map(|p| p.kind).collect::<Vec<_>>(), [Kind::Flash]);
        assert!(log.contains("eb: store: sd: no card (0x107)"));
        assert!(log.contains("eb: store: flash cap"));
    }

    #[test]
    fn a_board_without_a_slot_uses_flash_only() {
        let (t, log) = run(None, Ok(FLASH));
        assert_eq!(t.len(), 1);
        assert!(log.contains("no SD slot"));
    }

    #[test]
    fn nothing_mounting_is_no_store() {
        let (t, log) = run(Some(Err("x".into())), Err("y".into()));
        assert!(t.is_empty());
        assert!(log.contains("eb: store: flash: y") && log.contains("running without"));
    }

    #[test]
    fn the_sd_cap_is_half_of_the_room_and_counts_the_store_itself() {
        assert_eq!(sd_cap(card(100 << 20, 0)), 50 << 20);
        // The store holds 40 MB of the 100 MB the card has room for: still 50 MB, not 30.
        assert_eq!(sd_cap(card(60 << 20, 40 << 20)), 50 << 20);
        assert_eq!(sd_cap(card(u64::MAX, u64::MAX)), SD_CAP_MAX);
    }

    #[test]
    fn the_cluster_follows_the_size_of_the_card() {
        assert_eq!(sd_cluster(2 << 30), 4096);
        assert_eq!(sd_cluster(16 << 30), 8192);
        assert_eq!(sd_cluster(32 << 30), 16384);
        assert_eq!(sd_cluster(128 << 30), 32768);
    }

    #[test]
    fn a_nearly_full_card_is_left_alone() {
        let (t, log) = run(Some(Ok(card(1 << 20, 0))), Ok(FLASH));
        assert_eq!(t.iter().map(|p| p.kind).collect::<Vec<_>>(), [Kind::Flash]);
        assert!(log.contains("left alone"));
    }
}
