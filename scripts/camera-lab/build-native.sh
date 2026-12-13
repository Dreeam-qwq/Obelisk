#!/bin/bash
# Standalone synthetic test only; does not modify the application signing configuration.
set -euo pipefail
umask 077
cd "$(dirname "$0")"
src=../../apps/macos/Obelisk/Camera
out="$PWD/.build"
app="$out/CameraLab.app"
signer="${RCODESIGN:-$out/rcodesign}"
key="${CAMERA_LAB_KEY:-$HOME/Library/Application Support/ObeliskCameraLab/lab}"
[[ -s "$key.crt" && -s "$key.key" ]] || { echo "Missing local camera lab identity" >&2; exit 1; }
mkdir -p "$app/Contents/MacOS"
clang -O2 -Wall -Wextra -Werror -Wno-unused-parameter -fobjc-arc -fmodules \
    -mmacosx-version-min=26.4 -I"$src" "$src"/{CameraInput,OBCameraSession}.m native.m \
    -framework AppKit -framework AVFoundation -framework Accelerate -framework CoreVideo \
    -framework CoreMedia -framework Security -o "$app/Contents/MacOS/CameraLab"
cat >"$app/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>local.obelisk.CameraLab</string>
<key>CFBundleExecutable</key><string>CameraLab</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSCameraUsageDescription</key><string>Camera bridge synthetic test. No hardware access.</string>
</dict></plist>
EOF
# No microphone entitlement or input for the synthetic app.
plutil -create xml1 "$out/CameraLab.entitlements"
plutil -insert 'com\.apple\.security\.device\.camera' -bool YES "$out/CameraLab.entitlements"
"$signer" sign -C /dev/null --pem-file "$key.crt" --pem-file "$key.key" \
    --timestamp-url none --code-signature-flags runtime \
    --entitlements-xml-file "$out/CameraLab.entitlements" "$app"
fingerprint=$(openssl x509 -in "$key.crt" -outform DER | shasum -a 1 | cut -d' ' -f1)
codesign --verify --strict -R="certificate leaf = H\"$fingerprint\"" "$app"
codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -p -
"$app/Contents/MacOS/CameraLab"
