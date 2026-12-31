#!/bin/sh
# Builds dist/Volumutt-VERSION.dmg and the matching Homebrew cask, dist/volumutt.rb. Publishes nothing.
#   scripts/package.sh                                       a trial, signed for this Mac only
#   SIGN="Developer ID Application: ..." scripts/package.sh  signed
#   SIGN=... NOTARY=PROFILE scripts/package.sh               signed and notarized by Apple (uploads the .dmg to Apple)
# PROFILE is a name saved with `xcrun notarytool store-credentials`. No password belongs in this repo.
set -e
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' engine/Cargo.toml | head -1)
dmg="dist/Volumutt-$version.dmg"
mkdir -p dist
stage=$(mktemp -d) # macOS empties this folder by itself
# Keep this Mac's folder names out of the app.
export RUSTFLAGS="--remap-path-prefix=$PWD=volumutt --remap-path-prefix=$HOME/.cargo=cargo"
export CARGO_TARGET_DIR=target/package
APP="$stage/Volumutt.app" SIGN="$SIGN" scripts/build-app.sh
cp THIRD-PARTY-LICENSES.txt "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -quiet -ov -fs HFS+ -format UDZO -volname "Volumutt $version" -srcfolder "$stage" "$dmg"
if [ -n "$SIGN" ]; then codesign --timestamp --sign "$SIGN" "$dmg"; fi
if [ -n "$NOTARY" ]; then
  xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY" --wait
  xcrun stapler staple "$dmg"
fi
sum=$(shasum -a 256 "$dmg" | cut -d' ' -f1)
cat > dist/volumutt.rb <<C
cask "volumutt" do
  version "$version"
  sha256 "$sum"

  url "https://github.com/dibun75/volumutt/releases/download/v#{version}/Volumutt-#{version}.dmg"
  name "Volumutt"
  desc "Volume and output for each app"
  homepage "https://github.com/dibun75/volumutt"

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "Volumutt.app"

  uninstall quit: "dev.volumutt.app"

  zap trash: [
    "~/Library/Application Support/Volumutt",
    "~/Library/Preferences/dev.volumutt.app.plist",
  ]
end
C
echo "built $dmg and dist/volumutt.rb"
