cask "volumutt" do
  version "0.1.1"
  sha256 "ed4e20d04c2899c72f2fd18da4595958231f683af9042217857ac404a3ba85cf"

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
