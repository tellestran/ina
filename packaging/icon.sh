#!/bin/bash
# Redraws assets/Ina.icns and site/favicon.png from assets/logo.svg, in a plate colour and an ink colour.
#   packaging/icon.sh [preview.png] [plate] [ink]      default: near-black plate, white ink
set -euo pipefail
cd "$(dirname "$0")/.."
plate=${2:-#1b1822} ink=${3:-#f3f0f7}
work=$(mktemp -d)
swiftc -O -o "$work/draw" packaging/icon.swift
mkdir "$work/Ina.iconset"
for s in 16 32 128 256 512; do
  "$work/draw" assets/logo.svg "$work/Ina.iconset/icon_${s}x${s}.png" "$s" "$plate" "$ink"
  "$work/draw" assets/logo.svg "$work/Ina.iconset/icon_${s}x${s}@2x.png" $((s * 2)) "$plate" "$ink"
done
iconutil -c icns -o assets/Ina.icns "$work/Ina.iconset"
# The site's favicon: the same, but filling its square, as favicons do.
"$work/draw" assets/logo.svg site/favicon.png 64 "$plate" "$ink" full
"$work/draw" assets/logo.svg "${1:-$work/preview.png}" 512 "$plate" "$ink"
