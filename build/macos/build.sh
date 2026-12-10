#!/bin/bash
set -euo pipefail

project=$(cd "$(dirname "$0")/../.." && pwd)
version=$(node "$project/build/release-version.mjs")
output=${1:-"$project/dist/$version/macos"}
mkdir -p "$output"
output=$(cd "$output" && pwd)
cd "$project"

npm ci --prefix web --no-audit --no-fund
npm run build --prefix web
cargo build --release --locked --features bundled-ui
final_bundle="$output/cuttlefish.app"
package="cuttlefish Virtual Audio.pkg"
uninstaller="Uninstall cuttlefish Virtual Audio.pkg"
if [[ -e "$final_bundle" || -L "$final_bundle" ]]; then
    if [[ -L "$final_bundle" || -L "$final_bundle/Contents" || -L "$final_bundle/Contents/Info.plist" ]] ||
        [[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$final_bundle/Contents/Info.plist" 2>/dev/null) != io.soundrouter.app ]]; then
        printf 'Refusing to replace a different bundle: %s\n' "$final_bundle" >&2
        exit 73
    fi
fi

stage=$(mktemp -d "$output/.cuttlefish-package.XXXXXX")
trap 'find "$stage" -depth -delete' EXIT
bundle="$stage/cuttlefish.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
install -m 755 "${CARGO_TARGET_DIR:-target}/release/cuttlefish" "$bundle/Contents/MacOS/cuttlefish"
install -m 644 build/macos/Info.plist "$bundle/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Add :CFBundleShortVersionString string $version" "$bundle/Contents/Info.plist"
install -m 644 icons/icon.icns "$bundle/Contents/Resources/cuttlefish.icns"
mkdir -p "$stage/HAL" "$stage/install-scripts" "$stage/remove-scripts"
for scripts in "$stage/install-scripts" "$stage/remove-scripts"; do
    install -m 644 build/macos/driver-package-action.sh "$scripts/driver-package-action.sh"
done
package_hook() {
    local hook=$1 action=$2
    printf '#!/bin/sh\nexec /bin/sh "$(/usr/bin/dirname "$0")/driver-package-action.sh" %s "$3"\n' "$action" > "$hook"
    chmod 755 "$hook"
}
package_hook "$stage/install-scripts/preinstall" check
package_hook "$stage/install-scripts/postinstall" finish
package_hook "$stage/remove-scripts/postinstall" remove
bash "$project/driver/macos/build.sh" "$stage/HAL"
signing=()
identity=${CUTTLEFISH_INSTALLER_SIGNING_IDENTITY:-${SOUNDROUTER_INSTALLER_SIGNING_IDENTITY:-}}
if [[ -n $identity ]]; then
    signing=(--sign "$identity")
fi
pkgbuild --root "$stage/HAL" \
    --scripts "$stage/install-scripts" \
    --component-plist "$project/build/macos/driver-components.plist" \
    --install-location /Library/Audio/Plug-Ins/HAL \
    --identifier io.soundrouter.virtualaudio \
    --version "$version" ${signing[@]+"${signing[@]}"} "$stage/$package"
resources="$bundle/Contents/Resources"
install -m 644 "$stage/$package" "$resources/$package"
pkgbuild --nopayload --scripts "$stage/remove-scripts" \
    --identifier io.soundrouter.virtualaudio.uninstall \
    --version "$version" ${signing[@]+"${signing[@]}"} "$resources/$uninstaller"
codesign --sign "${CUTTLEFISH_APP_SIGNING_IDENTITY:-${SOUNDROUTER_APP_SIGNING_IDENTITY:--}}" "$bundle"
codesign --verify --strict "$bundle"
if [[ -d "$final_bundle" ]]; then
    mv "$final_bundle" "$stage/previous.app"
fi
if ! mv "$bundle" "$final_bundle"; then
    if [[ -d "$stage/previous.app" ]]; then mv "$stage/previous.app" "$final_bundle"; fi
    exit 1
fi
mv "$stage/$package" "$output/$package"
printf '%s\n' "$final_bundle" "$output/$package"
