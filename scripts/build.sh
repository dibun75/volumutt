#!/bin/sh
# Builds the engine inside a small app bundle, so macOS asks for (and remembers) the audio permission under our own name.
# Signed for this Mac only ("ad hoc"). The fixed identifier lets the permission survive rebuilds.
set -e
cd "$(dirname "$0")/.."
cargo build --release --features rt-audit
app="build/Volumutt Engine.app"
mkdir -p "$app/Contents/MacOS"
rm -f "$app/Contents/MacOS/volumutt-engine" # a new file, so a copy that is still running is not disturbed
cp target/release/volumutt-engine "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.volumutt.engine</string>
<key>CFBundleName</key><string>Volumutt Engine</string>
<key>CFBundleExecutable</key><string>volumutt-engine</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.0.1</string>
<key>LSMinimumSystemVersion</key><string>14.2</string>
<key>LSUIElement</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>Volumutt needs to hear each app to change its volume or send it to another speaker. Sound never leaves this Mac.</string>
</dict></plist>
P
codesign --force --sign - --identifier dev.volumutt.engine \
  --requirements '=designated => identifier "dev.volumutt.engine"' "$app"
echo "built $app"
