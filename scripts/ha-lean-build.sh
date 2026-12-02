#!/usr/bin/env bash
# Build the lean Home Assistant frontend bundle (docs/js/home-assistant-lean.md) in a throwaway
# Docker container and copy it to $OUT_DIR. The same script runs in CI (.github/workflows/ha-lean.yml).
#
# The frontend is tied to HA core's version, so the frontend release is the parameter:
#   HA_FRONTEND_VERSION    default 20261028.8 (HA core 2026.11.3)
#   HA_FRONTEND_REF        default embedded-panel-$HA_FRONTEND_VERSION, a tag in the fork: the
#                          embedded-panel commits on top of upstream's release tag
#   HA_FRONTEND_REPO       default https://github.com/lhns/ha-frontend.git
#   EMBEDDED_PANEL_CHUNKS  single (one classic script, default) or split
#   EMBEDDED_PANEL_BASE    URL path the bundle is served from, default /local/embedded-panel/
#   OUT_DIR                default <repo>/out/ha-lean (git-ignored; never commit the bundle)
#   CONTAINER              default eb-ha-build; removed on exit
# Needs Docker, about 3 GB of disk in the container and 4-8 GB of memory.
set -euo pipefail
export MSYS_NO_PATHCONV=1
repo=$(cd "$(dirname "$0")/.." && pwd)
version=${HA_FRONTEND_VERSION:-20261028.8}
ref=${HA_FRONTEND_REF:-embedded-panel-$version}
url=${HA_FRONTEND_REPO:-https://github.com/lhns/ha-frontend.git}
chunks=${EMBEDDED_PANEL_CHUNKS:-single}
base=${EMBEDDED_PANEL_BASE:-/local/embedded-panel/}
out=${OUT_DIR:-$repo/out/ha-lean}
name=${CONTAINER:-eb-ha-build}
# node 24.22.1 (the frontend's .nvmrc at 20261028.8), pinned by digest.
image=${NODE_IMAGE:-node:24.22.1-bookworm@sha256:d862bb5d082c5ae0210ac07e8c0344cb8cf7bef6d78e9b8c50c179da923108ea}

docker rm -f "$name" >/dev/null 2>&1 || true
docker run -d --name "$name" --memory "${MEMORY:-8g}" "$image" sleep infinity >/dev/null
trap 'docker rm -f "$name" >/dev/null' EXIT

docker exec -e REF="$ref" -e URL="$url" -e VERSION="$version" \
  -e EMBEDDED_PANEL_CHUNKS="$chunks" -e EMBEDDED_PANEL_BASE="$base" "$name" bash -euo pipefail -c '
  git clone --quiet --depth 1 --branch "$REF" "$URL" /w/fe
  cd /w/fe
  grep -q "version *= *\"$VERSION\"" pyproject.toml || { echo "ref $REF is not frontend $VERSION" >&2; exit 1; }
  [ "$(cat .nvmrc)" = "$(node -v | tr -d v)" ] || echo "warning: .nvmrc wants node $(cat .nvmrc), image has $(node -v)" >&2
  export COREPACK_ENABLE_DOWNLOAD_PROMPT=0
  corepack enable
  pnpm install --frozen-lockfile --reporter=append-only >/w/install.log 2>&1 || { tail -50 /w/install.log; exit 1; }
  NODE_OPTIONS=--max-old-space-size=6144 node embedded-panel/build.mjs
  echo "frontend $VERSION, ref $REF ($(git rev-parse HEAD)), chunks $EMBEDDED_PANEL_CHUNKS, base $EMBEDDED_PANEL_BASE" > embedded-panel/dist/BUILD.txt
'
rm -rf "$out"
mkdir -p "$out"
# Git Bash: MSYS_NO_PATHCONV keeps container paths intact, so the host path needs Windows form.
host_out=$out
if command -v cygpath >/dev/null; then host_out=$(cygpath -w "$out"); fi
docker cp "$name:/w/fe/embedded-panel/dist/." "$host_out"
cat "$out/BUILD.txt"
(cd "$out" && ls -l ./*.js && sha256sum ./*.js)
