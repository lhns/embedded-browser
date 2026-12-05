# CI runners

The Linux jobs of `.github/workflows/ci.yml` run on `ubuntu-latest` by default. Setting the
repository variable `LINUX_RUNNER` (Settings, Variables) to `embedded-browser` moves them to the
self-hosted ARC scale set (rootless Podman, max 2 runners, 16 GiB, lhns/k0s-flux). Unset it to go
back. `windows-latest` always runs on GitHub. The longer timeouts apply only while the variable is set.

Pieces that make the same workflow work on both:
- `.github/actions/rust-linux` installs rustup when missing and pins `CARGO_BUILD_JOBS` and
  `RUST_TEST_THREADS` to 4 (`nproc` reports the node, 20 CPUs, not the pod; 20 test threads made a
  timing test fail).
- Docker jobs pass the same pins into their containers.

Measured on PR #122 (self-hosted) against main on ubuntu-latest, minutes:

| job | self-hosted | ubuntu-latest |
|---|---|---|
| host (Linux) | 58 | 15 |
| heap-cap | 29 | 5 |
| js-soak | 19 | 4 |
| real-p4 | 69 | 7 |
| real-s3 | 89 | 9 |
| cross-p4 | 184 | 10 |
| qemu-s3 | 197 | 30 |

A full run takes about 6 h there (2 runners, cold caches). Known causes: a GHA-cache blob download
once stalled 2 h 20 min in a buildx image build; the 10 GB Actions cache evicts the multi-GB firmware
caches, so builds are cold.
