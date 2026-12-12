#!/bin/sh
# Runs a command inside the static musl build container, in the repo.
#
# The host cargo registry and a separate target dir are mounted so rebuilds are
# incremental. Output binaries land in target-musl/ in the repo. With
# NO_IMAGE_BUILD=1, the tesseract4dsm-rust image must exist already (CI builds
# it with a layer cache).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
if [ "${NO_IMAGE_BUILD:-}" != 1 ]; then
    docker build -q -f "$here/build/Dockerfile" --target rust -t tesseract4dsm-rust "$here/build" >/dev/null
fi
# Created here, or Docker creates it owned by root.
mkdir -p "$HOME/.cargo/registry"
exec docker run --rm -u "$(id -u):$(id -g)" \
  -v "$here:/src/app" \
  -v "$HOME/.cargo/registry:/opt/cargo/registry" \
  -e CARGO_TARGET_DIR=/src/app/target-musl \
  -e HOME=/tmp \
  tesseract4dsm-rust "$@"
