# Screenshot sample

`sample.sh <dir>` builds the workspace the site's screenshots show, along with the Ina settings to open it:

- **tidewater** (TypeScript): `main` with uncommitted changes, plus the worktrees `fog-warnings` and `pilot-boats`.
- **lantern** (Rust): `main`, plus the worktree `dim-at-dawn`.
- **Terminal shell:** opens in tidewater and shows `git log --oneline; git diff --stat`. It's named `zsh`, so the tab reads `zsh`, and it has a plain prompt, so no personal shell setup appears in a shot.
- **Ina's state:** both projects, tidewater in front with `berths.ts` open and the terminal below, in a 1440×900 point window. It uses its own `INA_CONFIG_DIR` and `INA_DATA_DIR`, so your own settings and sessions are untouched.

```sh
packaging/screenshots/sample.sh /tmp/ina-sample
```

The script prints the command that opens Ina on the sample. Ina rewrites the saved state while it runs, so run the script again whenever you need a fresh copy.

The site serves each screenshot as a JPEG, 2480 px wide (the widest the page shows it on a 2× screen) at quality 0.8, with the window's transparent corners filled in the frame's colour, `#0e0d12`. That's about 280 KB each instead of about 440 KB as PNG, and code text stays sharp. Don't use AVIF from `sips`: it writes large images as a grid of tiles, which Firefox-based browsers show as broken.
