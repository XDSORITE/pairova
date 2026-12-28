#!/bin/sh
# Pack the extension for Chrome/Edge and for Firefox into dist/.
set -eu
cd "$(dirname "$0")"
out=../dist
mkdir -p "$out"
for b in chrome firefox; do
  tmp=$(mktemp -d)
  cp -r src/. "$tmp/"
  cp "manifest.$b.json" "$tmp/manifest.json"
  rm -f "$out/pairova-extension-$b.zip"
  python3 -c 'import shutil,sys; shutil.make_archive(sys.argv[1], "zip", sys.argv[2])' "$out/pairova-extension-$b" "$tmp"
  rm -r "$tmp"
done
