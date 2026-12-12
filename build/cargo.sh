#!/bin/sh
# Runs cargo inside the static musl build container.
#
# The host cargo registry and a separate target dir are mounted so rebuilds are
# incremental. Output binaries land in target-musl/ in the repo.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
docker build -q -f "$here/build/Dockerfile" --target rust -t tesseract4dsm-rust "$here/build" >/dev/null
exec docker run --rm -u "$(id -u):$(id -g)" \
  -v "$here:/src/app" \
  -v "$HOME/.cargo/registry:/opt/cargo/registry" \
  -e CARGO_TARGET_DIR=/src/app/target-musl \
  -e HOME=/tmp \
  tesseract4dsm-rust cargo "$@"
