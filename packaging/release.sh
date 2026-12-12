#!/bin/bash
# Releases the version in Cargo.toml from this Mac, including the signed Sparkle appcast.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "release: $*" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || fail "no version in Cargo.toml"
tag="v$version"
name="Ina-$version-arm64.dmg"

# Only a clean, pushed main, on Apple silicon, and only a version not released before.
[ "$(uname -m)" = arm64 ] || fail "build on an Apple silicon Mac"
command -v gh >/dev/null || fail "install the GitHub CLI (gh) and sign in"
[ -z "$(git status --porcelain)" ] || fail "commit or stash your changes first"
[ "$(git branch --show-current)" = main ] || fail "release from main"
git fetch --quiet origin main
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || fail "main must match origin/main: push or pull first"
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null || git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null; then
  fail "$tag already exists: raise the version in Cargo.toml first"
fi
if gh release view "$tag" >/dev/null 2>&1; then fail "a release named $tag already exists"; fi

sparkle=$(bash packaging/sparkle.sh)
account=dev.ina.Ina
public_key=$("$sparkle/bin/generate_keys" --account "$account" -p) \
  || fail "import the Ina Sparkle signing key into this Mac's login Keychain"
[ "$public_key" = "$(cat packaging/sparkle-public-key)" ] \
  || fail "the Keychain signing key does not match Ina's published public key"

# A release is deliberate, so it uses every core, unlike the four-job limit for everyday builds.
jobs=$(sysctl -n hw.ncpu)
cargo test --locked --workspace -j "$jobs"
CARGO_BUILD_JOBS=$jobs INA_DIST_DIR=dist ./packaging/bundle.sh
[ -f "dist/$name" ] || fail "the build did not make dist/$name"

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/feed" "$work/check"
cp "dist/$name" "$work/feed/$name"
release_url="https://github.com/tellestran/ina/releases"
"$sparkle/bin/generate_appcast" --account "$account" --maximum-deltas 0 \
  --download-url-prefix "$release_url/download/$tag/" --link "$release_url/tag/$tag" \
  -o "$work/feed/appcast.xml" "$work/feed"
"$sparkle/bin/sign_update" --account "$account" --verify "$work/feed/appcast.xml"
cp "$work/feed/appcast.xml" dist/appcast.xml

(cd dist && shasum -a 256 "$name" appcast.xml > SHA256SUMS)
sum=$(awk 'NR == 1 { print $1; exit }' dist/SHA256SUMS)

# The tag names the commit and the image built from it. It is signed if git is set to sign tags.
git tag -a "$tag" -m "Ina $version" -m "SHA-256 $sum  $name"
git push origin "refs/tags/$tag"

gh release create "$tag" "dist/$name" dist/appcast.xml dist/SHA256SUMS --verify-tag --latest --title "Ina $version" --generate-notes \
  --notes "On first launch, open Ina once, then choose Open Anyway in System Settings → Privacy & Security." \
  || fail "$tag is pushed but the release was not made; finish with: gh release create $tag dist/$name dist/appcast.xml dist/SHA256SUMS --verify-tag --latest"

# What anyone downloads must match what was built here.
gh release download "$tag" --pattern "$name" --pattern appcast.xml --pattern SHA256SUMS --dir "$work/check"
(cd "$work/check" && shasum -a 256 -c SHA256SUMS) || fail "the published files do not match their checksums"
cmp -s "$work/check/SHA256SUMS" dist/SHA256SUMS || fail "the published checksums are not the ones built here"
echo "Released $tag: $name, SHA-256 $sum"
