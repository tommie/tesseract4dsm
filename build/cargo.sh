#!/bin/sh
# Runs cargo inside the static musl build container (see run.sh).
exec "$(dirname "$0")/run.sh" cargo "$@"
