#!/bin/bash
# CI-only Debug artifact. No distribution identity, Apple account, or release feed.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -m)" == arm64 ]] || { echo 'Requires Apple silicon' >&2; exit 1; }
out="$PWD/build/dev"
mkdir -p "$out"
plist="$out/Info.plist"
cp apps/macos/Config/Info.plist "$plist"
plutil -remove CFBundleURLTypes "$plist"
plutil -replace SUEnableAutomaticChecks -bool NO "$plist"
plutil -replace SUAutomaticallyUpdate -bool NO "$plist"

# An ad-hoc app and its bundled Sparkle framework have no common Apple Team ID.
# Only this isolated Debug target may load them without library validation.
ent="$out/Dev.entitlements"
cp apps/macos/Config/Obelisk.entitlements "$ent"
plutil -insert 'com\.apple\.security\.cs\.disable-library-validation' -bool YES "$ent"

xcodebuild -project apps/macos/Obelisk.xcodeproj -scheme Obelisk \
    -configuration Debug -derivedDataPath "$out/xcode" -jobs 3 \
    -destination 'generic/platform=macOS' ARCHS=arm64 ONLY_ACTIVE_ARCH=NO \
    -onlyUsePackageVersionsFromResolvedFile -disableAutomaticPackageResolution \
    PRODUCT_BUNDLE_IDENTIFIER=local.obelisk.fx.dev \
    'INFOPLIST_KEY_CFBundleDisplayName=Obelisk FX Dev' INFOPLIST_FILE="$plist" \
    'SWIFT_ACTIVE_COMPILATION_CONDITIONS=$(inherited) OBELISK_DEV_BUILD' \
    CODE_SIGN_IDENTITY=- EXPANDED_CODE_SIGN_IDENTITY=- CODE_SIGN_ENTITLEMENTS="$ent" \
    CODE_SIGN_INJECT_BASE_ENTITLEMENTS=NO ENABLE_DEBUG_DYLIB=NO COMPILER_INDEX_STORE_ENABLE=NO \
    CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=3 \
    -quiet build

app="$out/xcode/Build/Products/Debug/Obelisk.app"
codesign --verify --deep --strict "$app"
info="$app/Contents/Info.plist"
test "$(plutil -extract CFBundleIdentifier raw "$info")" = local.obelisk.fx.dev
test "$(plutil -extract SUAutomaticallyUpdate raw "$info")" = false
test "$(plutil -extract NSCameraUseContinuityCameraDeviceType raw "$info")" = true
plutil -extract NSCameraUsageDescription raw "$info"
codesign -d --entitlements - --xml "$app" 2>/dev/null | plutil -extract 'com\.apple\.security\.device\.camera' raw - | grep -qx true
test "$(lipo -archs "$app/Contents/MacOS/Obelisk")" = arm64
test "$(lipo -archs "$app/Contents/Helpers/SteamNative/obelisk-steam-sdk-x86_64")" = x86_64

# Preserve framework symlinks and executable bits across artifact upload.
ditto -c -k --keepParent "$app" "$out/Obelisk-Dreeam-Dev.zip"
(cd "$out" && shasum -a 256 Obelisk-Dreeam-Dev.zip > SHA256SUMS)
