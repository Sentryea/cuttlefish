#!/usr/bin/env bash
set -euo pipefail

fixture=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
project=$(cd -- "$fixture/../../../.." && pwd)
case "$(uname -s)" in
  Darwin) ;;
  *) printf '%s\n' 'The VST3 host fixture runs on macOS.' >&2; exit 1 ;;
esac

scratch=$(mktemp -d "${TMPDIR:-/tmp}/cuttlefish-vst3-fixture.XXXXXX")
printf 'Fixture workspace: %s\n' "$scratch"
bundle="$scratch/plugins nest/Fixture Gain.vst3"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources" "$scratch/src"
cp "$fixture/Info.plist" "$bundle/Contents/Info.plist"
cp "$fixture/moduleinfo.json" "$bundle/Contents/Resources/moduleinfo.json"
cp "$fixture/gain.rs" "$fixture/controller.rs" "$fixture/verify.rs" "$scratch/src/"
ln -s "$project/src/plugins" "$scratch/src/plugins"
ln -s "$project/native" "$scratch/native"
cp "$project/native/tests/vst3/Cargo.lock" "$scratch/Cargo.lock"

cat > "$scratch/Cargo.toml" <<'EOF'
[package]
name = "cuttlefish-vst3-platform-fixture"
version = "0.0.0"
edition = "2021"

[features]
desktop = []

[lib]
name = "fixture_gain"
crate-type = ["staticlib"]
path = "src/gain.rs"

[[bin]]
name = "verify"
path = "src/verify.rs"

[dependencies]
core-foundation = "=0.10.1"
json-five = "=0.3.1"
objc2 = "=0.6.5"
ron = "=0.12.3"
serde = { version = "=1.0.229", features = ["derive"] }
serde_json = "=1.0.154"
vst3 = "=0.3.0"
EOF

export CARGO_TARGET_DIR="$scratch/target"
cargo build --offline --manifest-path "$scratch/Cargo.toml" --lib
xcrun clang -bundle -Wl,-dead_strip \
  -Wl,-u,_bundleEntry -Wl,-u,_bundleExit -Wl,-u,_GetPluginFactory \
  -Wl,-exported_symbol,_bundleEntry -Wl,-exported_symbol,_bundleExit -Wl,-exported_symbol,_GetPluginFactory \
  "$CARGO_TARGET_DIR/debug/libfixture_gain.a" -liconv -lresolv \
  -o "$bundle/Contents/MacOS/FixtureGainDSP"
file "$bundle/Contents/MacOS/FixtureGainDSP"
CUTTLEFISH_VST3_FIXTURE_TRACE="$scratch/native lifecycle.log" \
  cargo run --offline --manifest-path "$scratch/Cargo.toml" --bin verify -- "$bundle"
