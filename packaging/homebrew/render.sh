#!/bin/bash
# Fills in the templates beside it from the files of a release:
#   render.sh 0.2.0 <folder with the release's files> <checkout of the tap>
set -euo pipefail
version=$1 files=$2 tap=$3
here=$(dirname "$0")

sha() { shasum -a 256 "$files/$1" | cut -d' ' -f1; }
macos=$(sha "hgem-$version-aarch64-apple-darwin.tar.gz")
linux=$(sha "hgem-$version-x86_64-unknown-linux-gnu.tar.gz")
dmg=$(sha "hiddengems_${version}_aarch64.dmg")

render() {
  # Without the comment at the top, which is about the template.
  sed -e '/^#/d' -e "s/@@VERSION@@/$version/g" -e "s/@@SHA_MACOS@@/$macos/" \
    -e "s/@@SHA_LINUX@@/$linux/" -e "s/@@SHA_DMG@@/$dmg/" "$here/$1" >"$2"
  if grep -n '@@' "$2"; then
    echo "$2 has a placeholder left" >&2
    exit 1
  fi
}
mkdir -p "$tap/Formula" "$tap/Casks"
render formula.rb "$tap/Formula/hiddengems.rb"
render cask.rb "$tap/Casks/hiddengems.rb"
