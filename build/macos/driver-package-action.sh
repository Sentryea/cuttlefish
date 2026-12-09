#!/bin/sh
set -eu
driver=/Library/Audio/Plug-Ins/HAL/SoundRouter.driver
refuse() { printf '%s\n' "$1" >&2; exit 73; }
[ "$3" = / ] || refuse 'Select the startup volume to manage the cuttlefish driver.'
for parent in /Library /Library/Audio /Library/Audio/Plug-Ins /Library/Audio/Plug-Ins/HAL; do
    [ ! -L "$parent" ] || refuse "Refusing a linked HAL path: $parent"
done
if [ -e "$driver" ] || [ -L "$driver" ]; then
    for item in "$driver" "$driver/Contents" "$driver/Contents/Info.plist"; do
        [ ! -L "$item" ] || refuse "Refusing a linked driver component: $item"
    done
    [ -d "$driver" ] && [ -f "$driver/Contents/Info.plist" ] &&
        [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$driver/Contents/Info.plist")" = io.soundrouter.driver ] ||
        refuse 'A different bundle occupies the cuttlefish HAL location.'
fi
case "${0##*/}" in
    preinstall) ;;
    postinstall)
        if [ -d "$driver" ]; then /bin/rm -R "$driver"; fi
        if /usr/sbin/pkgutil --pkg-info io.soundrouter.virtualaudio >/dev/null 2>&1; then
            /usr/sbin/pkgutil --forget io.soundrouter.virtualaudio
        fi
        ;;
    *) refuse 'Unexpected driver package action.' ;;
esac
