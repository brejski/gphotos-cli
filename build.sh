#!/usr/bin/env bash
# Build the gphotos-cli binary.
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null 2>&1; then
    echo "error: cargo (Rust) is not installed." >&2
    echo "Install it from https://rustup.rs and re-run ./build.sh" >&2
    exit 1
fi

echo "Building gphotos-cli (release)..."
cargo build --release

BIN="target/release/gphotos-cli"
echo
echo "Done. Binary is at: $(pwd)/$BIN"
echo "Try:  $BIN --help"
