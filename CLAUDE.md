# Working on Ina

## Development

- Limit local Cargo builds to four jobs; `packaging/release.sh` alone uses every core. Run the workspace suite with `cargo test --locked --workspace -j 4`. The ignored soak and large tests are for deliberate performance measurements.
- Set `INA_CONFIG_DIR` and `INA_DATA_DIR` to temporary directories when launching a development build to isolate settings, sessions, and plugins.
- Update all Rune dependency revisions and Cargo patch revisions together.
- Releases are built and published from a Mac, not CI: run `./packaging/release.sh` on a clean, pushed `main`. It tests, builds, tags `v<version>` with the disk image's SHA-256, publishes the image and `SHA256SUMS`, and checks the published copy.
- After publishing a release, update every macOS download button in `site/index.html` to link directly to the verified DMG. When changing the landing page, check that each download link works with JavaScript disabled.

## App-wide conventions

- Run blocking Git, filesystem, and language-server work off the UI thread. Report a change from the poll loop only when a redraw is needed.
- Check for unsaved edits before replacing, unloading, or closing a document. Confirm before overwriting a file that changed on disk.
- Keep the Rune root stable across renders to preserve overlays. Use shared controls and theme colours from `src/ui.rs` and virtualize long lists.
- Route shortcuts and palette commands through the same configurable action.

## Measuring memory

Measure with the window visible using `footprint <pid>` or `vmmap -summary <pid>`. Record idle and active drawing separately, along with window size and hardware. Include child processes when measuring a session with language servers.
