#!/bin/bash
# Releases the version in Cargo.toml from this Mac: tests, builds the disk image, records its
# checksum in an annotated tag and in SHA256SUMS, publishes both to a GitHub release, then
# downloads them back to check that what was published is what was built.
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

# A release is deliberate, so it uses every core, unlike the four-job limit for everyday builds.
jobs=$(sysctl -n hw.ncpu)
cargo test --locked --workspace -j "$jobs"
CARGO_BUILD_JOBS=$jobs ./packaging/bundle.sh
[ -f "dist/$name" ] || fail "the build did not make dist/$name"

(cd dist && shasum -a 256 "$name" > SHA256SUMS)
sum=$(cut -d' ' -f1 dist/SHA256SUMS)

# The tag names the commit and the image built from it. It is signed if git is set to sign tags.
git tag -a "$tag" -m "Ina $version" -m "SHA-256 $sum  $name"
git push origin "refs/tags/$tag"

gh release create "$tag" "dist/$name" dist/SHA256SUMS --verify-tag --title "Ina $version" --generate-notes \
  --notes "On first launch, open Ina once, then choose Open Anyway in System Settings → Privacy & Security." \
  || fail "$tag is pushed but the release was not made; finish with: gh release create $tag dist/$name dist/SHA256SUMS --verify-tag"

# What anyone downloads must match what was built here.
check=$(mktemp -d)
trap 'rm -r -- "$check"' EXIT
gh release download "$tag" --pattern "$name" --pattern SHA256SUMS --dir "$check"
(cd "$check" && shasum -a 256 -c SHA256SUMS) || fail "the published image does not match its checksum"
cmp -s "$check/SHA256SUMS" dist/SHA256SUMS || fail "the published checksum is not the one built here"
echo "Released $tag: $name, SHA-256 $sum"
