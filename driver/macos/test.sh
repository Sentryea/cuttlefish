#!/bin/bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/cuttlefish-mock.XXXXXX")
trap 'find "$work" -depth -delete' EXIT
export CUTTLEFISH_DRIVER_ARCH=$(uname -m)
export CUTTLEFISH_DRIVER_SIGNING_IDENTITY=-
bundle=$("$here/build.sh" "$work")
xcrun --sdk macosx clang++ -std=c++17 -O2 -Wall -Wextra -Werror \
    "$here/tests/mock_host.cpp" -framework CoreFoundation -o "$work/mock-host"
"$work/mock-host" "$bundle"
"$work/mock-host" "$bundle" restore
