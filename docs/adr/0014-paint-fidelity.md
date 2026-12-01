# 0014. Paint fidelity tiers

Status: Accepted (owner and advisor, 2026-12-01)
Date: 2026-12-01

## Context
- On the P4 estimate, raster is most of the work. Effects cost the most per pixel: blurred shadows (vello_cpu evaluates an erf and three `powf` per pixel), group opacity layers, gradients and transitions that repaint every frame (docs/m1/p4-speed-estimate.md).
- Exact output is the default rule: the goldens must match pixel for pixel. The shadow hole (ADR 0009, 2026-12-01) was the first change the owner accepted that moves rare pixels by one RGB565 step.
- Speed work needs a rule for when a change may alter pixels, and how much.

## Decision
Three tiers.
- **Exact:** always allowed. The output is identical; the goldens and the frame dumps match bit for bit.
- **Invisible:** at most one RGB565 step per channel, compared with the exact path. Allowed when the speed gate shows a gain. Each such change reports its largest step and how many pixels differ against the exact path, on the corpus and the effects page.
  - The shadow hole (ADR 0009) is the first case.
- **Visible simplification:** behind `Config::paint_quality`, which is `PaintQuality::Exact` by default.
  - `PaintQuality::Simplified` drops box and text shadows and makes transitions and animations jump to their end, through a user-agent sheet.
  - It has its own goldens (`*-simplified.png`) for the owner to look at.
  - The default flips only if H1 hardware misses the speed targets.
- **Measured only:** an effect is optimised only when it shows up on the speed suite's effects page (`testpages/effects.html`) or the corpus.

## Consequences
- An invisible-tier change can leave one-step differences on screen until the next full redraw of the same rows.
- Simplified mode changes what pages look like. Pages that rely on a shadow or a transition to show state lose that cue.
- Caches made for speed count in the heap-cap gate, and their code in the S3 flash budget.
