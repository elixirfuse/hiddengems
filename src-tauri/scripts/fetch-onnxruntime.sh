#!/bin/sh
# Puts ONNX Runtime where `cargo tauri build` picks it up (src-tauri/onnxruntime).
#
# 1.23.2 on purpose: it is the last release that runs on macOS 13 (13.4, hence the
# minimum in tauri.conf.json) and on Intel Macs
# (later dylibs are built for macOS 14, Apple silicon only). Check `otool -l | grep minos`
# before raising it.
set -eu
version=1.23.2
name=onnxruntime-osx-universal2-$version
sha256=49ae8e3a66ccb18d98ad3fe7f5906b6d7887df8a5edd40f49eb2b14e20885809
url=https://github.com/microsoft/onnxruntime/releases/download/v$version/$name.tgz

cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl --fail --location --silent --show-error --output "$work/ort.tgz" "$url"
echo "$sha256  $work/ort.tgz" | shasum -a 256 --check --quiet
tar -xzf "$work/ort.tgz" -C "$work"
mkdir -p onnxruntime
cp "$work/$name/lib/libonnxruntime.$version.dylib" onnxruntime/libonnxruntime.dylib
cp "$work/$name/LICENSE" "$work/$name/ThirdPartyNotices.txt" onnxruntime/
echo "ONNX Runtime $version is in src-tauri/onnxruntime"
