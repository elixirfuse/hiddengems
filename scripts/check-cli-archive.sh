#!/bin/bash
# Unpacks an archive of `pack-cli.sh` in an empty folder and sees that `hgem` starts there and
# finds ONNX Runtime and llama.cpp, without any variable and also through a link, as Homebrew
# makes one.
set -euo pipefail
archive=$1 version=$2
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
case $archive in
*.zip) 7z x -y -o"$work" "$archive" >/dev/null ;;
*) tar -xzf "$archive" -C "$work" ;;
esac
unset HG_ORT_DYLIB ORT_DYLIB_PATH
export HG_DATA_DIR=$work/data HG_MODELS_DIR=$work/models
# The real model is 1 GB. That this file cannot be read is a message of the loaded runtime.
mkdir -p "$HG_MODELS_DIR/embeddinggemma-2-onnx"
echo "not a model" >"$HG_MODELS_DIR/embeddinggemma-2-onnx/model.onnx"

check() {
  "$1" --version | grep -F "$version"
  shown=$("$1" --offline search x 2>&1 || true)
  echo "$shown"
  grep -q "Protobuf parsing failed" <<<"$shown"
  # The name of a card, or CPU. "nothing" when no part of llama.cpp could be loaded.
  "$1" status | grep "^answers run on:" | grep -v "nothing"
}
program=$(find "$work" -name hgem -type f -o -name hgem.exe -type f)
cd "$work"
if [ "$(uname)" = Linux ]; then
  ldd "$program"
  # Most servers have no Vulkan, and `hgem` has to start there too.
  if ldd "$program" | grep -E "not found|libvulkan|libgomp"; then exit 1; fi
fi
check "$program"
case $program in
*.exe) ;;
*)
  mkdir bin
  ln -s "$program" bin/hgem
  check "$work/bin/hgem" ;;
esac
echo "$archive works"
