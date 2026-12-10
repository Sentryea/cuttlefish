#!/bin/bash
set -euo pipefail
if [[ ${GITHUB_ACTIONS:-} != true || ${CUTTLEFISH_TEST_RUNNER:-} != github-hosted || $(uname -s) != Darwin ]]; then
    printf 'This installation test requires a disposable GitHub-hosted Mac.\n' >&2
    exit 1
fi

project=$(cd "$(dirname "$0")/../.." && pwd)
version=$(node "$project/build/release-version.mjs")
resources="$project/dist/$version/macos/cuttlefish.app/Contents/Resources"
install_pkg="$resources/cuttlefish Virtual Audio.pkg"
remove_pkg="$resources/Uninstall cuttlefish Virtual Audio.pkg"
hal=/Library/Audio/Plug-Ins/HAL
current="$hal/cuttlefish.driver"
legacy="$hal/SoundRouter.driver"
receipt=io.soundrouter.virtualaudio
absent() { [[ ! -e "$1" && ! -L "$1" ]]; }
empty_install() {
    absent "$current"
    absent "$legacy"
    ! pkgutil --pkg-info "$receipt" >/dev/null 2>&1 || return 1
}
install_pkg_at_root() { sudo /usr/sbin/installer -pkg "$1" -target /; }
current_only() {
    [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$current/Contents/Info.plist") == io.soundrouter.driver ]]
    [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' "$current/Contents/Info.plist") == 'cuttlefish Virtual Audio' ]]
    codesign --verify --strict "$current"
    absent "$legacy"
    pkgutil --pkg-info "$receipt"
    pkgutil --files "$receipt" | grep -E '(^|/)cuttlefish[.]driver/Contents/Info[.]plist$'
}

empty_install
scratch=$(mktemp -d "$RUNNER_TEMP/cuttlefish-hal.XXXXXX")
trap 'find "$scratch" -depth -delete' EXIT
pkgutil --expand-full "$install_pkg" "$scratch/expanded"
mkdir "$scratch/root"
old="$scratch/root/SoundRouter.driver"
ditto "$scratch/expanded/Payload/cuttlefish.driver" "$old"
/usr/libexec/PlistBuddy -c 'Set :CFBundleVersion 4' "$old/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Delete :CFBundleDisplayName' "$old/Contents/Info.plist"
codesign --force --sign - "$old"
cp "$project/build/macos/driver-components.plist" "$scratch/legacy.plist"
/usr/libexec/PlistBuddy -c 'Set :0:RootRelativeBundlePath SoundRouter.driver' "$scratch/legacy.plist"
pkgbuild --root "$scratch/root" --component-plist "$scratch/legacy.plist" \
    --install-location "$hal" --identifier "$receipt" --version "$version" "$scratch/legacy.pkg"

install_pkg_at_root "$install_pkg"
current_only
install_pkg_at_root "$remove_pkg"
empty_install
install_pkg_at_root "$scratch/legacy.pkg"
absent "$current"
[[ -d "$legacy" ]]
pkgutil --files "$receipt" | grep -E '(^|/)SoundRouter[.]driver/Contents/Info[.]plist$'
install_pkg_at_root "$install_pkg"
current_only
install_pkg_at_root "$install_pkg"
current_only
sudo ln -s "$scratch/root" "$legacy"
if install_pkg_at_root "$remove_pkg"; then exit 1; fi
[[ -L "$legacy" && -d "$current" && -d "$old" ]]
sudo /bin/rm "$legacy"
install_pkg_at_root "$remove_pkg"
empty_install
