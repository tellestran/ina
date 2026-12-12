#!/bin/bash
# Prints the path to the pinned Sparkle distribution used by packaging.
set -euo pipefail

version=2.10.1
sha256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
cd "$(dirname "$0")/.."
mkdir -p target
destination="$PWD/target/Sparkle-$version"

if [ ! -d "$destination" ]; then
  work=$(mktemp -d "$PWD/target/.sparkle.XXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  archive="$work/Sparkle.tar.xz"
  curl --proto '=https' --fail --silent --show-error --location --max-time 120 \
    "https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz" \
    --output "$archive"
  echo "$sha256  $archive" | shasum -a 256 -c - >&2
  mkdir "$work/Sparkle-$version"
  tar -xf "$archive" -C "$work/Sparkle-$version"
  # Another local build may have installed the same verified distribution meanwhile.
  mv -n "$work/Sparkle-$version" "$PWD/target"
fi

printf '%s\n' "$destination"
