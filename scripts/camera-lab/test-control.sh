#!/bin/bash
# Pass the directory containing the development UniFFI dylib from build-rust.sh.
set -euo pipefail
lib=$(cd "${1:?expected the directory containing libobelisk_bridge.dylib}" && pwd -P)
test -f "$lib/libobelisk_bridge.dylib"
cd "$(dirname "$0")/../.."
src=apps/macos/Obelisk
gen="$src/Bridge/Generated"
out=$(mktemp -d /private/tmp/obelisk-control.XXXXXXXX)
trap 'rm -rf "$out"' EXIT
for file in CameraInput OBCameraSession; do
    clang -fobjc-arc -fmodules -c "$src/Camera/$file.m" -o "$out/$file.o"
done
swiftc -swift-version 6 -strict-concurrency=complete -warnings-as-errors \
    -import-objc-header "$src/Camera/OBCameraSession.h" -I "$gen" \
    "$gen/ObeliskBridge.swift" "$src/App/L10n.swift" "$src/Camera/CameraSharing.swift" \
    scripts/camera-lab/control.swift "$out"/*.o -L "$lib" -lobelisk_bridge \
    -framework Accelerate -framework CoreVideo -framework Security -o "$out/control"
# Cargo embeds a transient build-output path in the dylib install name.
DYLD_LIBRARY_PATH="$lib" "$out/control"
