#!/bin/bash
# Inspect the shipped binaries and installer without changing the system HAL.
set -euo pipefail
project=$(cd "$(dirname "$0")/../.." && pwd)
version=$(node "$project/build/release-version.mjs")
out=${1:-"$project/dist/$version/macos"}
app="$out/cuttlefish.app"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/cuttlefish-package-check.XXXXXX")
trap 'find "$scratch" -depth -delete' EXIT
pkgutil --expand-full "$out/cuttlefish Virtual Audio.pkg" "$scratch/pkg"
resources="$app/Contents/Resources"
cmp "$resources/cuttlefish Virtual Audio.pkg" "$out/cuttlefish Virtual Audio.pkg"
pkgutil --expand-full "$resources/Uninstall cuttlefish Virtual Audio.pkg" "$scratch/removal"
driver="$scratch/pkg/Payload/cuttlefish.driver"

expect() { [[ $2 == "$3" ]] || { printf '%s: expected <%s>, got <%s>\n' "$1" "$3" "$2" >&2; exit 1; }; }
info() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"; }
attr() { xmllint --xpath "string(/pkg-info/@$1)" "$scratch/pkg/PackageInfo"; }

expect 'CLI' "$("$app/Contents/MacOS/cuttlefish" --version)" "cuttlefish $version"
expect 'app identity' "$(info "$app" CFBundleIdentifier)" io.soundrouter.app
expect 'driver identity' "$(info "$driver" CFBundleIdentifier)" io.soundrouter.driver
expect 'driver display name' "$(info "$driver" CFBundleDisplayName)" 'cuttlefish Virtual Audio'
expect 'HAL payload' "$(find "$scratch/pkg/Payload" -name '*.driver' -print)" "$driver"
expect 'installer identity' "$(attr identifier)" io.soundrouter.virtualaudio
expect 'installer version' "$(attr version)" "$version"
expect 'install location' "$(attr install-location)" /Library/Audio/Plug-Ins/HAL
expect 'uninstaller identity' "$(xmllint --xpath 'string(/pkg-info/@identifier)' "$scratch/removal/PackageInfo")" io.soundrouter.virtualaudio.uninstall
expect 'uninstaller version' "$(xmllint --xpath 'string(/pkg-info/@version)' "$scratch/removal/PackageInfo")" "$version"
for package in pkg removal; do
    cmp "$scratch/$package/Scripts/driver-package-action.sh" "$project/build/macos/driver-package-action.sh"
done
for hook in pkg/Scripts/preinstall pkg/Scripts/postinstall removal/Scripts/postinstall; do
    test -x "$scratch/$hook"
    /bin/sh -n "$scratch/$hook"
done
expect 'app build number' "$(info "$app" CFBundleVersion)" "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$project/build/macos/Info.plist")"
expect 'HAL build number' "$(info "$driver" CFBundleVersion)" "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$project/driver/macos/Info.plist")"
for bundle in "$app" "$driver"; do
    expect 'bundle version' "$(info "$bundle" CFBundleShortVersionString)" "$version"
    expect 'bundle executable' "$(info "$bundle" CFBundleExecutable)" cuttlefish
    codesign --verify --strict "$bundle"
done
test -s "$app/Contents/Resources/$(info "$app" CFBundleIconFile)"
printf 'cuttlefish %s: app, CLI, driver, install and uninstall packages verified.\n' "$version"
