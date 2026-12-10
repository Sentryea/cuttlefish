#!/bin/bash
set -euo pipefail

if [[ $# != 1 ]]; then
    printf 'Usage: %s OUTPUT_DIRECTORY\n' "$0" >&2
    exit 64
fi

source_dir=$(cd "$(dirname "$0")" && pwd)
arch=${CUTTLEFISH_DRIVER_ARCH:-${SOUNDROUTER_DRIVER_ARCH:-$(uname -m)}}
case "$arch" in
    arm64|x86_64) ;;
    *) printf 'Unsupported driver architecture: %s\n' "$arch" >&2; exit 64 ;;
esac

mkdir -p "$1"
output=$(cd "$1" && pwd)
target="$output/cuttlefish.driver"
if [[ -e "$output/SoundRouter.driver" || -L "$output/SoundRouter.driver" ]]; then
    printf 'Use a clean build directory. To update an installed driver, use the cuttlefish installer.\n' >&2
    exit 73
fi
if [[ -e "$target" || -L "$target" ]]; then
    if [[ -L "$target" || -L "$target/Contents" || -L "$target/Contents/Info.plist" ]] ||
        [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$target/Contents/Info.plist" 2>/dev/null) != io.soundrouter.driver ]]; then
        printf 'Refusing to replace a different bundle: %s\n' "$target" >&2
        exit 73
    fi
fi

stage=$(mktemp -d "$output/.cuttlefish-driver.XXXXXX")
keep_stage=0
trap 'if [[ $keep_stage == 0 ]]; then find "$stage" -depth -delete; fi' EXIT
bundle="$stage/cuttlefish.driver"
mkdir -p "$bundle/Contents/MacOS"
install -m 644 "$source_dir/Info.plist" "$bundle/Contents/Info.plist"
version=$(cargo metadata --locked --no-deps --format-version=1 --manifest-path "$source_dir/../../Cargo.toml" |
    plutil -extract packages.0.metadata.tauri-winres.ProductVersion raw -o - -)
/usr/libexec/PlistBuddy -c "Add :CFBundleShortVersionString string $version" "$bundle/Contents/Info.plist"
xcrun --sdk macosx clang++ -std=c++17 -arch "$arch" -mmacosx-version-min=11.0 \
    -bundle -O2 -fvisibility=hidden -Wall -Wextra -Werror \
    "$source_dir/hal.cpp" -framework CoreFoundation \
    -o "$bundle/Contents/MacOS/cuttlefish"
codesign --sign "${CUTTLEFISH_DRIVER_SIGNING_IDENTITY:-${SOUNDROUTER_DRIVER_SIGNING_IDENTITY:--}}" "$bundle"
codesign --verify --strict "$bundle"

if [[ -d "$target" ]]; then
    previous="$stage/previous.driver"
    mv "$target" "$previous"
    keep_stage=1
    if ! mv "$bundle" "$target"; then
        if [[ ! -e "$target" && ! -L "$target" ]] && mv "$previous" "$target"; then
            keep_stage=0
        else
            printf 'Previous bundle preserved at: %s\n' "$previous" >&2
        fi
        exit 1
    fi
    keep_stage=0
else
    mv "$bundle" "$target"
fi
printf '%s\n' "$target"
