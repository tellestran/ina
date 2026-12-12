<p align="center">
  <img src="assets/logo-readme.svg" width="96" alt="Ina's jellyfish">
</p>

<h1 align="center">Ina</h1>

<p align="center">A quiet place to read code.</p>

<p align="center">
  <img src="site/shots/ink.jpg" alt="Ina showing a TypeScript file with changed lines marked, the project's files beside it, and a terminal below.">
</p>

A small, native code editor for Mac, made for reading code and reviewing Git changes. It idles at about 90 MB.

## Install

You'll need an Apple silicon Mac running macOS 13 or later.

1. Download the latest `.dmg` from the [Releases](https://github.com/tellestran/ina/releases/latest) page.
2. Open it and drag **Ina** into **Applications**.
3. On first launch, open Ina once, then choose **Open Anyway** in System Settings → Privacy & Security.

To open a folder from a shell, as with `code .`, run `./install.sh` from a clone of this repository. It installs Ina and links the `ina` command into `~/.local/bin`. Then:

```sh
cd ~/src/my-project
ina .
```

Choose **Ina → Check for Updates…** to install later releases from within the app.

## Build it yourself

Install Rust 1.98 or later and the Xcode Command Line Tools, then run this from the repository root:

```sh
./packaging/bundle.sh
```

The first build also downloads Zig, Ghostty, and Sparkle, so give it a few minutes. You'll find the app and a disk image in `dist/`.
