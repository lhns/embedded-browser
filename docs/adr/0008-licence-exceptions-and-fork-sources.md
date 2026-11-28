# 0008. Licence exceptions and fork sources

Status: Accepted
Date: 2026-11-28
Supersedes: the cargo-deny part of 0005

## Context
The first `cargo deny` run failed on `webpki-roots` (CDLA-Permissive-2.0, the licence of the Mozilla CA bundle data), pulled in by `ureq` in the host simulator. The owner's patch policy (ADR 0002) also means our own forks of Servo/Blitz/linebender crates will appear as git sources.

## Decision
- Keep ADR 0005's allow list for the whole tree.
- Allow CDLA-Permissive-2.0 as a per-crate exception for `webpki-roots` only. It is a permissive data licence, and the crate is used only by the host simulator, never by firmware.
- Allow git sources from `https://github.com/lhns/*` (our forks). All other git sources stay denied.
- Forks of MPL-2.0 crates (Stylo) publish their changes under MPL-2.0 in the public fork, which the fork itself satisfies.

## Consequences
- Any further licence needs another per-crate exception and a new ADR.
- Fork patches can be referenced from the root workspace without failing the licence job.
