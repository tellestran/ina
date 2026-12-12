#!/bin/bash
# Builds dist/Ina.app and dist/Ina-<version>-<arch>.dmg, for dragging to Applications.
# Signed ad hoc: no Apple account, so macOS asks before it first opens on another Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
sparkle=$(bash packaging/sparkle.sh)
public_key=$(cat packaging/sparkle-public-key)
cargo build --release --locked

dist=${INA_DIST_DIR:-dist}
mkdir -p "$dist"
work=$(mktemp -d "$dist/.build.XXXXXX")
trap 'rm -r -- "$work"' EXIT
app="$work/Ina.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/ina "$app/Contents/MacOS/ina"
cp assets/file-icons/LICENSE "$app/Contents/Resources/Material-Icon-Theme-LICENSE.txt"
cp assets/Ina.icns "$app/Contents/Resources/Ina.icns"
cp crates/ghostty/LICENSE "$app/Contents/Resources/OpenCode-LICENSE.txt"
# The shell command, `ina .`; install.sh links it onto the PATH.
cp packaging/ina "$app/Contents/Resources/ina"
mkdir "$app/Contents/Frameworks"
framework="$app/Contents/Frameworks/Sparkle.framework"
ditto "$sparkle/Sparkle.framework" "$framework"
cp "$sparkle/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE.txt"
codesign --verify --deep --strict "$framework"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Ina</string>
  <key>CFBundleDisplayName</key><string>Ina</string>
  <key>CFBundleIdentifier</key><string>dev.ina.Ina</string>
  <key>CFBundleExecutable</key><string>ina</string>
  <key>CFBundleIconFile</key><string>Ina</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>SUFeedURL</key><string>https://github.com/tellestran/ina/releases/latest/download/appcast.xml</string>
  <key>SUPublicEDKey</key><string>$public_key</string>
  <key>SUVerifyUpdateBeforeExtraction</key><true/>
  <key>SURequireSignedFeed</key><true/>
  <key>SUEnableAutomaticChecks</key><false/>
  <key>SUAllowsAutomaticUpdates</key><false/>
  <key>CFBundleDocumentTypes</key><array><dict>
    <key>CFBundleTypeName</key><string>Folder</string>
    <key>CFBundleTypeRole</key><string>Viewer</string>
    <key>LSHandlerRank</key><string>Alternate</string>
    <key>LSItemContentTypes</key><array><string>public.folder</string></array>
  </dict></array>
</dict></plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
codesign --force --sign - --identifier dev.ina.Ina "$app"
codesign --verify --deep --strict "$app"

# The disk image's window: Ina beside Applications on a background drawn for it (packaging/dmg.swift),
# laid out by Finder itself, which keeps the layout in the image's .DS_Store.
volume="Ina $version"
if [ -e "/Volumes/$volume" ]; then
  echo "A disk called $volume is mounted. Eject it first: hdiutil detach \"/Volumes/$volume\"" >&2
  exit 1
fi
# Icon centres, and where Finder puts their labels, in the 660 by 420 point window.
app_x=170 folder_x=490 icon_y=154 label_y=229
mkdir -p "$work/dmg/.background"
ditto "$app" "$work/dmg/Ina.app"
swiftc -O -o "$work/draw" packaging/dmg.swift
swiftc -O -o "$work/folder" packaging/folder.swift
for scale in 1 2; do
  "$work/draw" assets/logo.svg "$work/bg-$scale.png" "$scale" "$app_x" "$folder_x" "$icon_y" "$label_y"
done
tiffutil -cathidpicheck "$work/bg-1.png" "$work/bg-2.png" -out "$work/dmg/.background/background.tiff" >/dev/null 2>&1

rw="$work/rw.dmg"
hdiutil create -quiet -volname "$volume" -srcfolder "$work/dmg" -fs HFS+ -format UDRW -size 80m "$rw"
mount=$(hdiutil attach -readwrite -noverify -noautoopen "$rw" | sed -n 's|^/dev/[^[:space:]]*[[:space:]]*Apple_HFS[[:space:]]*||p')
[ "$mount" = "/Volumes/$volume" ] || { echo "The image mounted at '$mount', not /Volumes/$volume" >&2; exit 1; }
detach() { for _ in 1 2 3 4 5; do hdiutil detach -quiet "$mount" && return; sleep 2; done; hdiutil detach -force "$mount"; }
# Finder may ask once whether this terminal can control it.
# Applications is an alias rather than a link, so it can wear its own icon (packaging/folder.swift).
osascript -e "tell application \"Finder\" to make new alias file at disk \"$volume\" to (POSIX file \"/Applications\") with properties {name:\"Applications\"}" >/dev/null
"$work/folder" "$mount/Applications"
osascript <<APPLESCRIPT
tell application "Finder"
  tell disk "$volume"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set pathbar visible of container window to false
    set opts to the icon view options of container window
    set arrangement of opts to not arranged
    set icon size of opts to 112
    set text size of opts to 13
    set label position of opts to bottom
    set shows item info of opts to false
    set background picture of opts to file ".background:background.tiff"
    set position of item "Ina.app" of container window to {$app_x, $icon_y}
    set position of item "Applications" of container window to {$folder_x, $icon_y}
    close
    open
    -- Finder sizes a reopened window as it likes, so the size is set last, in the window it saves.
    set the bounds of container window to {200, 120, 860, 568}
    update without registering applications
    delay 2
    close
  end tell
end tell
APPLESCRIPT
# Finder writes .DS_Store when it closes the window; wait for it rather than for time.
for _ in $(seq 20); do [ -s "$mount/.DS_Store" ] && break; sleep 0.5; done
[ -s "$mount/.DS_Store" ] || { detach; echo "Finder didn't save the window's layout" >&2; exit 1; }
# The disk wears the app's icon. hdiutil leaves this file out of -srcfolder, and Finder's
# layout above drops it too, so it goes in last.
cp assets/Ina.icns "$mount/.VolumeIcon.icns"
SetFile -a C "$mount"
rm -rf "$mount/.fseventsd" "$mount/.Trashes"
sync
detach

dmg="$dist/Ina-$version-$arch.dmg"
hdiutil convert -quiet "$rw" -format UDZO -imagekey zlib-level=9 -ov -o "$dmg"
hdiutil verify -quiet "$dmg"

# The app beside the image, replaced whole.
if [ -e "$dist/Ina.app" ]; then mv "$dist/Ina.app" "$work/old.app"; fi
mv "$app" "$dist/Ina.app"
du -sh "$dist/Ina.app" "$dmg"
