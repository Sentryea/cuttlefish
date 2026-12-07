#!/usr/bin/env bash
set -euo pipefail

project=$(cd "$(dirname "$0")/../.." && pwd)
[[ $(uname -s) == Linux ]] || { echo 'Run this build on Linux.' >&2; exit 1; }
cd "$project"
npm ci --prefix web --no-audit --no-fund
npm run build --prefix web
cargo build --release --locked --features bundled-ui
binary="${CARGO_TARGET_DIR:-target}/release/cuttlefish"
version=$(node build/release-version.mjs "$binary")
output="$project/dist/$version/linux"
mkdir -p "$output"
install -m 755 "$binary" "$output/cuttlefish"
printf '%s\n' "$output/cuttlefish"
