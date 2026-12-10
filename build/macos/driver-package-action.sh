#!/bin/sh
set -eu
hal=/Library/Audio/Plug-Ins/HAL
current="$hal/cuttlefish.driver"
legacy="$hal/SoundRouter.driver"
refuse() { printf '%s\n' "$1" >&2; exit 73; }
[ "${2:-}" = / ] || refuse 'Select the startup volume to manage the cuttlefish driver.'
for parent in /Library /Library/Audio /Library/Audio/Plug-Ins "$hal"; do
    [ ! -L "$parent" ] || refuse "Refusing a linked HAL path: $parent"
done
for driver in "$current" "$legacy"; do
    if [ ! -e "$driver" ] && [ ! -L "$driver" ]; then continue; fi
    for item in "$driver" "$driver/Contents" "$driver/Contents/Info.plist"; do
        [ ! -L "$item" ] || refuse "Refusing a linked driver component: $item"
    done
    [ -d "$driver" ] && [ -f "$driver/Contents/Info.plist" ] &&
        [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$driver/Contents/Info.plist")" = io.soundrouter.driver ] ||
        refuse "A different bundle occupies $driver."
done
case "$1" in
    check) ;;
    finish)
        [ -d "$current" ] || refuse 'The cuttlefish driver payload is missing.'
        [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' "$current/Contents/Info.plist")" = 'cuttlefish Virtual Audio' ] ||
            refuse 'The new cuttlefish driver was not installed; keeping the previous driver.'
        /usr/bin/codesign --verify --strict "$current"
        if [ -d "$legacy" ]; then /bin/rm -R "$legacy"; fi
        ;;
    remove)
        for driver in "$current" "$legacy"; do
            if [ -d "$driver" ]; then /bin/rm -R "$driver"; fi
        done
        if /usr/sbin/pkgutil --pkg-info io.soundrouter.virtualaudio >/dev/null 2>&1; then
            /usr/sbin/pkgutil --forget io.soundrouter.virtualaudio
        fi
        ;;
    *) refuse 'Unexpected driver package action.' ;;
esac
