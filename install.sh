#!/bin/bash
# Builds Ina and puts it in /Applications (or the folder given), replacing the one there.
# Settings, session and plugins are elsewhere and stay. Safe to run from Ina's own terminal.
set -euo pipefail
cd "$(dirname "$0")"
apps=${1:-/Applications}
app="$apps/Ina.app"

[ -w "$apps" ] || { echo "Can't write to $apps" >&2; exit 1; }
if [ -d /Volumes/Ina ]; then
  echo "Ina's disk image is mounted. Eject it first: hdiutil detach /Volumes/Ina" >&2
  exit 1
fi

# Four cores: this runs on laptops.
CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4} packaging/bundle.sh

# Copied beside the old one first, so a failed copy leaves that in place. Renaming is safe while it runs.
new=$(mktemp -d "$apps/.ina-install.XXXXXX")
restore() {
  if [ ! -e "$app" ] && [ -e "$new/old.app" ]; then mv "$new/old.app" "$app"; fi
  rm -rf -- "$new"
}
trap restore EXIT
ditto dist/Ina.app "$new/Ina.app"
codesign --verify --strict "$new/Ina.app"
if [ -e "$app" ]; then mv "$app" "$new/old.app"; fi
mv "$new/Ina.app" "$app"

echo "Installed $app"
if pgrep -qf "^$app/Contents/MacOS/ina"; then
  echo "Ina is still running the old version: save your files, then quit it (⌘Q) and open it again."
else
  echo "Open it with: open $app"
fi
