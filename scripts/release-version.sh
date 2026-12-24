#!/bin/bash
# The version is written in six files, and crates.io, Tauri and npm each read their own.
#
#   scripts/release-version.sh set 0.2.0     writes it everywhere, lock files included
#   scripts/release-version.sh check 0.2.0   fails if any place says something else
set -euo pipefail
cd "$(dirname "$0")/.."

mode=${1:-} version=${2:-}
if [[ ! $mode =~ ^(set|check)$ || ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]]; then
  echo "usage: $0 set|check X.Y.Z" >&2
  exit 2
fi

# File, what it must match, how often. The pattern ends where the version starts.
places=(
  'Cargo.toml|^version = "|1'
  'Cargo.toml|^hiddengems.* path = .* version = "|4'
  'src-tauri/Cargo.toml|^version = "|1'
  'src-tauri/tauri.conf.json|^  "version": "|1'
  'ui/package.json|^  "version": "|1'
  'ui/package-lock.json|^(  |      )"version": "|2'
)

wrong=0
for place in "${places[@]}"; do
  IFS='|' read -r file rest <<<"$place"
  count=${rest##*|}
  pattern=${rest%|*}
  if [[ $mode == set ]]; then
    # The first matches only: further down, package-lock.json lists the dependencies.
    NEW=$version PATTERN=$pattern COUNT=$count perl -i -pe '
      BEGIN { $left = $ENV{COUNT} }
      $left-- if $left && s/($ENV{PATTERN})[^"]+/$1$ENV{NEW}/' "$file"
  fi
  found=$(PATTERN=$pattern COUNT=$count perl -ne '
    BEGIN { $left = $ENV{COUNT} }
    if ($left && /$ENV{PATTERN}([^"]+)/) { $left--; print "$+\n" }' "$file")
  if [[ $(grep -cxF -- "$version" <<<"$found") != "$count" ]]; then
    echo "$file: expected $version $count times, found: $(tr '\n' ' ' <<<"$found")" >&2
    wrong=1
  fi
done

if [[ $mode == set ]]; then
  cargo update --workspace --quiet
  (cd src-tauri && cargo update --workspace --quiet)
fi
exit $wrong
