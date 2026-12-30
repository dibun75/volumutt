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
swiftc -O -swift-version 5 -parse-as-library -target arm64-apple-macosx14.2 \
  -import-objc-header engine/include/volumutt.h app/Volumutt.swift \
  target/release/libvolumutt_engine.a -framework CoreAudio -o "$bin.new"
mv -f "$bin.new" "$bin" # a new file, so a copy that is still running is not disturbed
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
<key>NSAudioCaptureUsageDescription</key><string>Volumutt needs to hear each app to change its volume or send it to another speaker. Sound never leaves this Mac.</string>
</dict></plist>
P
codesign --force --sign - --identifier dev.volumutt.app \
  --requirements '=designated => identifier "dev.volumutt.app"' "$app"
echo "built $app"
