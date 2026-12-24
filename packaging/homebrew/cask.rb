# The desktop app. `render.sh` fills in the @@...@@ and the release workflow puts the result
# into elixirfuse/homebrew-tap as Casks/hiddengems.rb.
cask "hiddengems" do
  version "@@VERSION@@"
  sha256 "@@SHA_DMG@@"

  url "https://github.com/elixirfuse/hiddengems/releases/download/v#{version}/hiddengems_#{version}_aarch64.dmg"
  name "hiddengems"
  desc "Search your own files by meaning and ask questions about them, offline"
  homepage "https://github.com/elixirfuse/hiddengems"

  depends_on arch: :arm64
  depends_on macos: :ventura

  app "hiddengems.app"

  # Not ~/Library/Application Support/hiddengems: `hgem` keeps the same index and models there.
  zap trash: [
    "~/Library/Caches/app.hiddengems.desktop",
    "~/Library/Preferences/app.hiddengems.desktop.plist",
    "~/Library/Saved Application State/app.hiddengems.desktop.savedState",
    "~/Library/WebKit/app.hiddengems.desktop",
  ]

  caveats <<~EOS
    hiddengems.app is not signed with an Apple developer account, so macOS blocks its first
    start. To allow it, run:
      xattr -dr com.apple.quarantine "#{appdir}/hiddengems.app"
    or open System Settings > Privacy & Security and choose "Open Anyway".
  EOS
end
