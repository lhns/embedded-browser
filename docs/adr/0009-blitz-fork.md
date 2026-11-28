# 0009. Blitz fork for rendering gaps

Status: Accepted
Date: 2026-11-28

## Context
- The M1 side-by-side (docs/m1/side-by-side.md) found gaps where our render differs from Servo and Chromium: the article infobox's `<caption>` is not rendered, the search box has no placeholder, and a text input without a CSS width is 300px wide.
- All three are in blitz-dom (one also in blitz-paint). ADR 0002 says source changes go into our own forks, with nothing upstream.
- The `linear-gradient(160deg)` gap is not a Blitz bug. Our render matches the spec's colours to within 4 levels (8-bit), the RGB565 half-step, and the visible difference is RGB565 banding of a very low-contrast fade.

## Decision
- **Fork:** `lhns/blitz`, branch `embedded-browser-patches`, based on `1c447cb07a60249eeed942f080e6985224ed61ac`. That is the 0.3.0-beta.6 release commit, from the crates' `.cargo_vcs_info.json`; the fork's package sources are identical to the published crates.
- **Patches:** one commit per fix, pinned at `0abb9289e01712e6044dec49a952f340e6a764ab`.
  - `f83a14a1`: text input placeholders, styled by `::placeholder`, with Chromium's `#757575` as the UA colour. The code is upstream Blitz PR 1815 (open), unchanged.
  - `c45549ea`: table captions. The table's node lays out the wrapper box (captions plus grid), then insets its own box to the grid. Self-contained in blitz-dom; no Taffy fork, since the Taffy PR said to be needed is about scroll overflow.
  - `560997bf`: text inputs are `size` characters wide (default 20, 0.6em each) instead of 300px.
  - `48a3673e`: the placeholder UA colour applies to inputs and textareas only, as the placeholder commit's own test expects.
  - `0abb9289`: forms with a `file:` action submit (GET adds the query, POST navigates without a body), for the simulator's `file:` pages.
- **Wiring:** `[patch.crates-io]` at that revision for every crate we use from the Blitz repo (blitz-dom, blitz-html, blitz-paint, blitz-traits, stylo_taffy, debug_timer). The same entries go in the root `Cargo.toml` and in `boards/p4-function-ev/Cargo.toml`, so host goldens and firmware render the same.
- Nothing goes upstream: no issues, PRs or comments. Commit messages name upstream PRs only in plain text.

## Consequences
- **On a Blitz bump:** start a new branch from the new release commit (from `.cargo_vcs_info.json`) and cherry-pick the patches upstream does not yet cover; check them against the goldens and pin both manifests to the new head. Old branches stay, and are never force-pushed, so pinned revisions of older commits keep building.
- Each patch is a rebase cost. Prefer upstream PRs' code when one exists (as for placeholders), so the conflict is smaller once it lands.
- `[patch]` does not travel with the crate: every workspace that builds the engine must repeat these entries, or it gets stock Blitz (and the engine's fork-dependent tests fail).
- The caption patch has no real wrapper box: the table node's own layout is the table box, and the captions sit outside it (the top ones at negative `y`).
