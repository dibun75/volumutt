#!/bin/sh
# Builds the menu bar app: build/Volumutt.app. Signed for this Mac only ("ad hoc").
# The fixed identifier lets the audio permission survive rebuilds.
# scripts/package.sh sets APP (where to build) and SIGN (a Developer ID certificate) for a release.
set -e
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.2
cargo build --release --lib
app="${APP:-build/Volumutt.app}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' engine/Cargo.toml | head -1)
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp app/Volumutt.icns app/menubar.svg "$app/Contents/Resources/"
bin="$app/Contents/MacOS/Volumutt"
# The compiler notes the Shortcuts actions, and Apple's tool turns the notes into the list that macOS reads.
target="${CARGO_TARGET_DIR:-target}"
work="$target/shortcuts"
rm -rf "$work" && mkdir -p "$work"
echo '["AppIntent", "AppEntity", "AppEnum", "AppShortcutsProvider"]' > "$work/protocols.json"
swiftc -O -wmo -swift-version 5 -parse-as-library -target arm64-apple-macosx14.2 \
  -module-name Volumutt -emit-const-values-path "$work/Volumutt.swiftconstvalues" \
  -Xfrontend -const-gather-protocols-file -Xfrontend "$work/protocols.json" \
  -import-objc-header engine/include/volumutt.h app/*.swift \
  "$target/release/libvolumutt_engine.a" -framework CoreAudio -framework AudioToolbox -o "$bin.new"
if [ -n "$APP" ]; then strip -S "$bin.new"; fi # a release leaves out debug notes, which name folders on this Mac
mv -f "$bin.new" "$bin" # a new file, so a copy that is still running is not disturbed
printf '%s\n' "$PWD"/app/*.swift > "$work/sources"
echo "$PWD/$work/Volumutt.swiftconstvalues" > "$work/values"
xcrun appintentsmetadataprocessor --output "$app/Contents/Resources" --module-name Volumutt \
  --toolchain-dir "$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain" --sdk-root "$(xcrun --show-sdk-path)" \
  --xcode-version "$(xcodebuild -version | awk '/Build/ {print $3}')" --platform-family macOS \
  --deployment-target 14.2 --target-triple arm64-apple-macosx14.2 \
  --source-file-list "$work/sources" --swift-const-vals-list "$work/values" --force --quiet-warnings
cat > "$app/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.volumutt.app</string>
<key>CFBundleName</key><string>Volumutt</string>
<key>CFBundleExecutable</key><string>Volumutt</string>
<key>CFBundleIconFile</key><string>Volumutt</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>14.2</string>
<key>LSUIElement</key><true/>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>dev.volumutt.app</string>
<key>CFBundleURLSchemes</key><array><string>volumutt</string></array>
</dict></array>
<key>NSAppleEventsUsageDescription</key><string>Volumutt pauses Music and Spotify during a call and lets them play on afterwards.</string>
<key>NSAudioCaptureUsageDescription</key><string>Volumutt needs to hear each app to change its volume or send it to another speaker. Sound stays on this Mac, unless you choose an AirPlay speaker.</string>
</dict></plist>
P
# The AirPlay player is an app of its own inside ours, so that it can't take Volumutt down with it.
air="$app/Contents/Helpers/Volumutt AirPlay.app"
mkdir -p "$air/Contents/MacOS"
clang -fobjc-arc -O2 -Wall -Wextra -Wno-unused-parameter -Werror -arch arm64 -mmacosx-version-min=14.2 \
  -framework Cocoa -framework AVFoundation -framework AVKit -framework CoreMedia -framework QuartzCore \
  -o "$air/Contents/MacOS/volumutt-airplay.new" app/airplay/main.m
mv -f "$air/Contents/MacOS/volumutt-airplay.new" "$air/Contents/MacOS/volumutt-airplay"
cat > "$air/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.volumutt.airplay</string>
<key>CFBundleName</key><string>Volumutt AirPlay</string>
<key>CFBundleExecutable</key><string>volumutt-airplay</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>14.2</string>
<key>LSUIElement</key><true/>
</dict></plist>
P
if [ -n "$SIGN" ]; then
  codesign --force --options runtime --timestamp --sign "$SIGN" "$air"
  codesign --force --options runtime --timestamp --entitlements app/Volumutt.entitlements \
    --identifier dev.volumutt.app --sign "$SIGN" "$app"
else
  codesign --force --sign - "$air"
  codesign --force --sign - --identifier dev.volumutt.app \
    --requirements '=designated => identifier "dev.volumutt.app"' "$app"
fi
echo "built $app"
