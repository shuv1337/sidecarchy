#!/bin/sh
set -eu
export RUSTUP_AUTO_INSTALL=0
exec python3 "$(dirname "$0")/seam3.py" "$@"
