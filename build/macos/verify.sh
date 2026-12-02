#!/bin/bash
# Inspect the shipped binaries and installer without changing the system HAL.
set -euo pipefail
project=$(cd "$(dirname "$0")/../.." && pwd)
version=$(cargo pkgid --locked --manifest-path "$project/Cargo.toml")
version=${version##*#}; version=${version##*@}
out=${1:-"$project/dist/$version/macos"}
app="$out/cuttlefish.app"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/cuttlefish-package-check.XXXXXX")
trap 'find "$scratch" -depth -delete' EXIT
pkgutil --expand-full "$out/cuttlefish Virtual Audio.pkg" "$scratch/pkg"
driver="$scratch/pkg/Payload/SoundRouter.driver"

expect() { [[ $2 == "$3" ]] || { printf '%s: expected <%s>, got <%s>\n' "$1" "$3" "$2" >&2; exit 1; }; }
info() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"; }
attr() { xmllint --xpath "string(/pkg-info/@$1)" "$scratch/pkg/PackageInfo"; }

expect 'CLI' "$("$app/Contents/MacOS/cuttlefish" --version)" "cuttlefish $version"
expect 'app identity' "$(info "$app" CFBundleIdentifier)" io.soundrouter.app
expect 'driver identity' "$(info "$driver" CFBundleIdentifier)" io.soundrouter.driver
expect 'installer identity' "$(attr identifier)" io.soundrouter.virtualaudio
expect 'installer version' "$(attr version)" "$version"
expect 'install location' "$(attr install-location)" /Library/Audio/Plug-Ins/HAL
expect 'web version' "$(node -p 'require(process.argv[1]).version' "$project/web/package.json")" "$version"
for bundle in "$app" "$driver"; do
    expect 'bundle version' "$(info "$bundle" CFBundleShortVersionString)" "$version"
    expect 'bundle executable' "$(info "$bundle" CFBundleExecutable)" cuttlefish
    codesign --verify --strict "$bundle"
done
test -s "$app/Contents/Resources/$(info "$app" CFBundleIconFile)"
printf 'cuttlefish %s: app, CLI, embedded driver and installer metadata verified.\n' "$version"
