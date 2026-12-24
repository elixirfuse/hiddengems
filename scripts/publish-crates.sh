#!/bin/bash
# Publishes the crates that crates.io does not have in this version yet. A run that stopped
# halfway can therefore be started again: cargo itself refuses the whole batch when one of
# them is already there.
set -euo pipefail
cd "$(dirname "$0")/.."

packages=()
while read -r name version; do
  # The index's layout: https://doc.rust-lang.org/cargo/reference/registry-index.html
  status=$(curl --silent --show-error --retry 5 --output index.tmp --write-out '%{http_code}' \
    "https://index.crates.io/${name:0:2}/${name:2:2}/$name")
  case $status in
    200) known=$(jq -r .vers index.tmp) ;;
    404) known= ;;
    *) echo "crates.io answered $status for $name" >&2; rm -f index.tmp; exit 1 ;;
  esac
  rm -f index.tmp
  if grep -qxF -- "$version" <<<"$known"; then
    echo "$name $version is already published"
  else
    packages+=(-p "$name")
  fi
done < <(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | "\(.name) \(.version)"')

if [[ ${#packages[@]} == 0 ]]; then
  echo "Nothing to publish"
  exit 0
fi
cargo publish --locked "${packages[@]}" "$@"
