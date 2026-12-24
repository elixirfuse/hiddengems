# The command. `render.sh` fills in the @@...@@ and the release workflow puts the result
# into whit3rabbit/homebrew-tap as Formula/hiddengems.rb.
class Hiddengems < Formula
  desc "Search your own files by meaning and ask questions about them, offline"
  homepage "https://github.com/elixirfuse/hiddengems"
  version "@@VERSION@@"
  license "MIT"

  on_macos do
    depends_on arch: :arm64
    # For the ONNX Runtime that comes with it.
    depends_on macos: :sonoma
    on_arm do
      url "https://github.com/elixirfuse/hiddengems/releases/download/v@@VERSION@@/hgem-@@VERSION@@-aarch64-apple-darwin.tar.gz"
      sha256 "@@SHA_MACOS@@"
    end
  end

  on_linux do
    depends_on arch: :x86_64
    on_intel do
      url "https://github.com/elixirfuse/hiddengems/releases/download/v@@VERSION@@/hgem-@@VERSION@@-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "@@SHA_LINUX@@"
    end
  end

  def install
    # `hgem` follows the link and finds its libraries beside itself.
    libexec.install Dir["*"]
    bin.install_symlink libexec/"hgem"
  end

  def caveats
    <<~EOS
      Download the models for search and answers (up to 4.4 GB):
        hgem setup
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/hgem --version")
  end
end
