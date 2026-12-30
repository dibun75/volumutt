#!/bin/sh
# Builds the menu bar app: build/Volumutt.app. Signed for this Mac only ("ad hoc").
# The fixed identifier lets the audio permission survive rebuilds.
set -e
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=14.2
cargo build --release --lib
app="build/Volumutt.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp app/Volumutt.icns app/menubar.svg "$app/Contents/Resources/"
bin="$app/Contents/MacOS/Volumutt"
# The compiler notes the Shortcuts actions, and Apple's tool turns the notes into the list that macOS reads.
work="target/shortcuts"
rm -rf "$work" && mkdir -p "$work"
echo '["AppIntent", "AppEntity", "AppEnum", "AppShortcutsProvider"]' > "$work/protocols.json"
swiftc -O -wmo -swift-version 5 -parse-as-library -target arm64-apple-macosx14.2 \
  -module-name Volumutt -emit-const-values-path "$work/Volumutt.swiftconstvalues" \
  -Xfrontend -const-gather-protocols-file -Xfrontend "$work/protocols.json" \
  -import-objc-header engine/include/volumutt.h app/*.swift \
  target/release/libvolumutt_engine.a -framework CoreAudio -o "$bin.new"
mv -f "$bin.new" "$bin" # a new file, so a copy that is still running is not disturbed
printf '%s\n' "$PWD"/app/*.swift > "$work/sources"
echo "$PWD/$work/Volumutt.swiftconstvalues" > "$work/values"
xcrun appintentsmetadataprocessor --output "$app/Contents/Resources" --module-name Volumutt \
  --toolchain-dir "$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain" --sdk-root "$(xcrun --show-sdk-path)" \
  --xcode-version "$(xcodebuild -version | awk '/Build/ {print $3}')" --platform-family macOS \
  --deployment-target 14.2 --target-triple arm64-apple-macosx14.2 \
  --source-file-list "$work/sources" --swift-const-vals-list "$work/values" --force --quiet-warnings
cat > "$app/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.volumutt.app</string>
<key>CFBundleName</key><string>Volumutt</string>
<key>CFBundleExecutable</key><string>Volumutt</string>
<key>CFBundleIconFile</key><string>Volumutt</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.0.1</string>
<key>LSMinimumSystemVersion</key><string>14.2</string>
<key>LSUIElement</key><true/>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>dev.volumutt.app</string>
<key>CFBundleURLSchemes</key><array><string>volumutt</string></array>
</dict></array>
<key>NSAppleEventsUsageDescription</key><string>Volumutt pauses Music and Spotify during a call and lets them play on afterwards.</string>
<key>NSAudioCaptureUsageDescription</key><string>Volumutt needs to hear each app to change its volume or send it to another speaker. Sound never leaves this Mac.</string>
</dict></plist>
P
codesign --force --sign - --identifier dev.volumutt.app \
  --requirements '=designated => identifier "dev.volumutt.app"' "$app"
echo "built $app"
