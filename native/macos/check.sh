#!/bin/sh
set -eu

native_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
build_dir=$(mktemp -d "$native_dir/.check.XXXXXX")
cleanup() {
    for output in core_audio.o desktop.o mock smoke desktop; do
        if [ -f "$build_dir/$output" ]; then
            unlink "$build_dir/$output"
        fi
    done
    rmdir "$build_dir"
}
trap cleanup EXIT
export TMPDIR="$build_dir"

compile() {
    xcrun --sdk macosx clang -std=c11 -O2 -mmacosx-version-min=12.0 \
        -Wall -Wextra -Werror -Werror=unguarded-availability-new "$@"
}
link() {
    compile "$@" "$build_dir/core_audio.o" -framework CoreAudio -framework CoreFoundation \
        -framework Foundation -framework AppKit -framework AVFoundation
}

compile -fobjc-arc -fblocks -c "$native_dir/core_audio.m" -o "$build_dir/core_audio.o"
compile -fobjc-arc -c "$native_dir/desktop.m" -o "$build_dir/desktop.o"
compile -fobjc-arc "$native_dir/tests/desktop.m" "$build_dir/desktop.o" -framework AppKit -o "$build_dir/desktop"
link -fobjc-arc -fblocks "$native_dir/tests/mock.m" -o "$build_dir/mock"
link "$native_dir/tests/smoke.c" -o "$build_dir/smoke"
"$build_dir/mock"
"$build_dir/smoke"
"$build_dir/desktop"
