#!/bin/sh
# Runs all formatting checks, linters and unit tests. Used by the pre-commit
# hook; run it directly before pushing too.
#
# Rust checks run in the build container (build/cargo.sh) so results don't
# depend on the host toolchain. To fix formatting:
#   ./build/cargo.sh fmt && (cd ui-src && npm run format)
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

step() { printf '==> %s\n' "$*"; }

step rustfmt
./build/cargo.sh fmt --check
step clippy
./build/cargo.sh clippy --release --all-targets --quiet -- -D warnings
step cargo test
./build/cargo.sh test --release --quiet

step shellcheck
shellcheck build/*.sh tools/pin-models tools/set-version .githooks/* build/spk/bin/* build/spk/sss/* build/spk/scripts/* build/spk/ui/api.cgi

cd ui-src
[ -d node_modules ] || npm ci --no-fund --no-audit --silent
step prettier
npm run --silent format:check
step eslint
npm run --silent lint
step vue-tsc
npm run --silent typecheck
