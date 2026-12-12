# Changelog

Ina follows [semantic versioning](https://semver.org) while it is before 1.0: a new minor version may add features and change behaviour, a patch only fixes. Releases are tagged `v<version>`.

## 0.4.0

Merges the upstream project's 0.3.0 into this fork. Upstream's 0.3.0 and this fork's 0.3.0 were different releases, so this one takes the next number.

### Added

- **Switching branches.** Pick a branch from the palette; unsaved files are saved first and the switch stops if one can't be.
- **File icons** in the file tree and tabs.
- **Font fallbacks** for characters the chosen font lacks.
- **Updates from inside the app.** Ina → Check for Updates… installs later releases (Sparkle).

### Changed

- Update checks and release links point at `tellestran/ina`.

## 0.3.0

### Added

- **Auto save.** With `editor.auto_save` on, an edited file is saved once typing pauses for `editor.auto_save_delay` seconds (1 by default), and every edited file is saved when the window loses focus. A file that changed on disk is never overwritten: it still waits for a save by hand. Off by default.
- **Inline blame.** With the caret on a line, a faint note after it names who last changed the line, when, and the commit's subject. Hover the note to see the commit's message and the change itself. Turn it off with `editor.inline_blame`.
- **`ina .` in a shell.** Open a folder from a terminal, as with `code .`. Settings → Editor → Shell installs or removes the `ina` command in `~/.local/bin`, and warns if that folder isn't on your `PATH`. The same two actions are in the command palette, and `./install.sh` links the command too.
- **Settings in the app menu.** The Ina menu has Settings… (⌘,), through the same configurable action as the shortcut.
- **A designed disk image.** The window that opens with the download is laid out with a background, a clearer Applications folder, and a volume named "Ina 0.3.0" with Ina's icon. It says up front that macOS asks once, on first open, for Open Anyway.

### Changed

- Settings are read again when Ina regains focus, so edits to the config file from another editor show up without a restart.
- A development build run outside `Ina.app`, as with `cargo run`, shows Ina's icon in the Dock.

### Fixed

- The gutter's blame column no longer sits invisibly over the code when blame is off, where clicking it could open a commit review.

## 0.2.0

- Find and replace, multiple cursors, toggle comment, and moving and duplicating lines; ⌘D selects the next match.
- Create, rename and trash files and folders from the sidebar.
- Word-level highlights within changed lines in diffs; added lines are tinted into the gutter instead of marked with a bar.
- Changes to ignored files cost nothing, a file change runs only `git status`, and worktrees out of sight keep their counts with a light pass.
- The TypeScript plugin can be installed from Settings → Plugins.

## 0.1.0

First release.
