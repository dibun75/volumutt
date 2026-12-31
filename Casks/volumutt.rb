cask "volumutt" do
  version "0.1.0"
  sha256 "1db337878ce0cea3369049e8b4c6697b50e43f717f0dc73cc400af2dec27d2f7"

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
