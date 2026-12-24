#!/bin/bash
# Packs a built `hgem` with the libraries it loads beside it, where it looks for them:
#   scripts/pack-cli.sh 0.2.0 aarch64-apple-darwin
# writes dist/hgem-0.2.0-aarch64-apple-darwin.tar.gz, a .zip for Windows.
#
# 1.28.3 on purpose: Microsoft's builds from 1.29 on send usage data to it. Before raising it,
# see that `strings` finds no ORT_DISABLE_TELEMETRY in the library, and compare speed and
# vectors. It needs macOS 14.
set -euo pipefail
version=$1 target=$2
runtime=1.28.3
cd "$(dirname "$0")/.."

case $target in
aarch64-apple-darwin)
  asset=osx-arm64-$runtime.tgz library=libonnxruntime.dylib program=hgem
  sha256=c436bd9f47dbce6f6311ccc21de97f829b3c862c09d24aa321958cb72f0a1d32 ;;
x86_64-unknown-linux-gnu)
  asset=linux-x64-$runtime.tgz library=libonnxruntime.so program=hgem
  sha256=db14e4863bd37893fc59729d986ab2a0d043d10b7d44da1913c4982b7e3d009c ;;
x86_64-pc-windows-msvc)
  asset=win-x64-$runtime.zip library=onnxruntime.dll program=hgem.exe
  sha256=1d6fab48e85f948436af7c8c971d2c145cf224e2c444755dec894f8b0de11a83 ;;
*) echo "no ONNX Runtime is pinned for $target" >&2 && exit 1 ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --location --silent --show-error --retry 5 --output "$work/runtime" \
  "https://github.com/microsoft/onnxruntime/releases/download/v$runtime/onnxruntime-$asset"
# Git Bash on the Windows runners has no `shasum`.
if command -v shasum >/dev/null; then check=(shasum -a 256); else check=(sha256sum); fi
echo "$sha256  $work/runtime" | "${check[@]}" --check --quiet
mkdir "$work/unpacked"
case $asset in
*.zip) 7z x -y -o"$work/unpacked" "$work/runtime" >/dev/null ;;
*) tar -xzf "$work/runtime" -C "$work/unpacked" ;;
esac

name=hgem-$version-$target
folder=$work/$name
from=$work/unpacked/onnxruntime-${asset%.*}
mkdir "$folder"
cp "target/release/$program" LICENSE "$folder/"
# Follows the links that the archives for Linux have.
cp -L "$from/lib/$library" "$folder/$library"
cp "$from/LICENSE" "$folder/onnxruntime-LICENSE"
cp "$from/ThirdPartyNotices.txt" "$folder/onnxruntime-ThirdPartyNotices.txt"
llama=$(ls -dt "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/llama-cpp-sys-2-*/llama.cpp | head -1)
cp "$llama/LICENSE" "$folder/llama.cpp-LICENSE"

# Built with `llama-modules`: the libraries that `hgem` needs to start, and the ones for each kind
# of processor and card, of which it takes the best that loads. On a Mac all of it is in `hgem`.
case $target in
*-linux-* | *-windows-*)
  built=$(ls -dt target/release/build/llama-cpp-sys-2/*/out/backends | head -1)
  ls "$built"/*ggml-vulkan.* "$built"/*ggml-cpu-*
  cp "$built"/* "$folder/"
  case $target in
  # With their links, because programs ask for `libllama.so.0`.
  *-linux-*) cp -P "$built"/../lib/*.so* "$folder/" ;;
  *) cp "$built"/../bin/*.dll "$folder/" ;;
  esac ;;
esac

if [ "$program" = hgem.exe ]; then
  # Windows itself has no C++ runtime, and Microsoft allows programs to bring it along.
  studio=$("/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" \
    -latest -products '*' -property installationPath)
  redist=$(ls -d "$(cygpath "$studio")"/VC/Redist/MSVC/14.*/x64/Microsoft.VC*.CRT | tail -1)
  cp "$redist"/{msvcp140,msvcp140_1,vcruntime140,vcruntime140_1}.dll "$folder/"
fi

mkdir -p dist
if [ "$program" = hgem.exe ]; then
  rm -f "dist/$name.zip"
  (cd "$work" && 7z a out.zip "$name" >/dev/null)
  mv "$work/out.zip" "dist/$name.zip"
else
  tar -czf "dist/$name.tar.gz" -C "$work" "$name"
fi
ls -l dist
