cask "volumutt" do
  version "0.3.0"
  sha256 "80b2a6be51e75c7bf9b1e79aeca54fcd7e1a4555e5be43971dba49aa8e208970"

  url "https://github.com/dibun75/volumutt/releases/download/v#{version}/Volumutt-#{version}.dmg"
  name "Volumutt"
  desc "Volume and output for each app"
  homepage "https://github.com/dibun75/volumutt"

  depends_on arch: :arm64
  depends_on macos: :sonoma

  app "Volumutt.app"

  uninstall quit: "dev.volumutt.app"

  zap trash: [
    "~/Library/Application Support/Volumutt",
    "~/Library/Preferences/dev.volumutt.app.plist",
  ]
end
