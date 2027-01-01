cask "volumutt" do
  version "0.1.2"
  sha256 "fe10af1857cd0e40ac5a9326007a673f42d1c47d4a628b03a1b98704ab63900a"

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
