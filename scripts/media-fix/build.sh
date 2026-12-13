#!/bin/bash
# Assemble a local FX runtime, never modify the installed one or the signed release pin.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
voile="${VOILE_SOURCE:-$here/../../../Voile}"
base="${FX_RUNTIME:-$HOME/Library/Application Support/com.zagrios.obelisk/Voile/current}"
build="$voile/build/linux"
usr="$build/sysroot/usr"
lib=lib/x86_64-linux-gnu
src="$usr/$lib"
version=1.28.10
out="${1:?usage: build.sh NEW_DIRECTORY}"
[[ ! -e "$out" && ! -L "$out" ]] || { echo "Destination already exists: $out" >&2; exit 1; }
[[ "$(plutil -extract linux.debian-root raw -o - "$base/runtime.json")" == debian-root-trixie-20261109 &&
   "$(plutil -extract tag raw -o - "$base/.obelisk-fx-overlay.json")" == v0.1.14-metalfx ]] ||
    { echo "Unsupported Voile root or FX overlay" >&2; exit 1; }
for module in gstreamer gstreamer-plugins-base; do
    grep -Fxq "Version: $version" "$src/pkgconfig/$module-1.0.pc" ||
        { echo "Build Voile's Linux sysroot with GStreamer $version first" >&2; exit 1; }
done

# Build under a private sibling so failure never leaves a usable-looking output.
work="$(mktemp -d "$(cd "$(dirname "$out")" && pwd -P)/.fx-media.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
runtime="$work/current"
[[ ! -L "$base" ]] || { echo "Expected a physical FX runtime" >&2; exit 1; }
case "$work/" in
    "$(cd "$base" && pwd -P)/"*) echo "Destination inside the source runtime" >&2; exit 1 ;;
esac
cp -cRP "$base" "$runtime"
linux="$runtime/linux"
dst="$linux/root/usr/$lib"
plugins=gstreamer-1.0
scanner=gstreamer1.0/gstreamer-1.0/gst-plugin-scanner
# Same runtime subset as stage_gstreamer in Voile. Keep FX's HLS and RTSP plugins.
for file in "$src"/libgst*.so.0; do
    rm -f "$dst/${file##*/}" "$dst/${file##*/}".*
done
cp -P "$src"/libgst*.so.0* "$dst/"
cp "$src/$plugins"/*.so "$dst/$plugins/"
cp "$src/$scanner" "$dst/$scanner"
for module in gstreamer gst-plugins-base gst-libav; do
    cp "$build/src/$module/COPYING" "$runtime/licenses/linux/$module.txt"
done
cp "$voile/LICENSE" "$runtime/licenses/linux/gst-libav-GPL.txt"

# Optional local window server built from the matching FX protocol revision.
if [[ -n "${FX_WSD:-}" ]]; then
    codesign --verify --strict "$FX_WSD"
    lipo -verify_arch arm64 "$FX_WSD"
    install -m 755 "$FX_WSD" "$linux/engine/wsd"
    codesign --verify --strict "$linux/engine/wsd"
fi

# Load from the clone, not a user registry, build directory or modified plugin path.
mkdir -m 700 "$work/home"
FEXDARWIN_LKD=1 FEXDARWIN_ROOT="$linux/root" FEXDARWIN_ROOT_RO=1 \
    FEXDARWIN_BIND="/opt/tools=$usr/bin:ro;/opt/obelisk=$linux/guest:ro;/home/user=$work/home" \
    "$linux/engine/run-with-timeout.sh" 60 "$linux/engine/fexdarwin-run" \
    --env HOME=/home/user --env PATH=/opt/tools:/usr/bin:/bin \
    /bin/sh -ec 'for element in filesrc videoconvert avdec_h264; do
        gst-inspect-1.0 --atleast-version="$1" "$element"
    done' sh "$version"
jq --arg version "$version" '.linux.gstreamer = $version' "$runtime/runtime.json" > "$work/manifest"
mv "$work/manifest" "$runtime/runtime.json"
mv -n "$runtime" "$out"
echo "FX with GStreamer $version: $out"
