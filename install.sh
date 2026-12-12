#!/bin/bash
# Builds Ina and puts it in /Applications (or the folder given), replacing the one there.
# Settings, session and plugins are elsewhere and stay. Safe to run from Ina's own terminal.
set -euo pipefail
cd "$(dirname "$0")"
apps=${1:-/Applications}
app="$apps/Ina.app"

[ -w "$apps" ] || { echo "Can't write to $apps" >&2; exit 1; }
# Its disk image is called "Ina <version>", or "Ina" before 0.2.1.
for v in /Volumes/Ina /Volumes/Ina\ [0-9]*; do
  if [ -d "$v" ]; then
    echo "Ina's disk image is mounted. Eject it first: hdiutil detach \"$v\"" >&2
    exit 1
  fi
done

# Four cores: this runs on laptops.
CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4} INA_DIST_DIR=dist packaging/bundle.sh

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

# `ina .` in a shell, as `code .` is. Only a link of ours, or none, is replaced.
bin=${INA_BIN_DIR:-$HOME/.local/bin}
link="$bin/ina"
if { [ -e "$link" ] || [ -L "$link" ]; } && ! { [ -L "$link" ] && [[ "$(readlink "$link")" == */Ina.app/Contents/Resources/ina ]]; }; then
  echo "$link is something else: left alone, so 'ina' in a shell isn't Ina's."
else
  mkdir -p "$bin"
  ln -sfn "$app/Contents/Resources/ina" "$link"
  echo "Linked $link: open a folder with 'ina .'"
  case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "$bin isn't on your PATH: add it to use 'ina'." ;;
  esac
fi
if pgrep -qf "^$app/Contents/MacOS/ina"; then
  echo "Ina is still running the old version: save your files, then quit it (⌘Q) and open it again."
else
  echo "Open it with: open $app"
fi
