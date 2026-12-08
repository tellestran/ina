# Language plugins

Enable Go or TypeScript in **Settings → Plugins**. With the appropriate server enabled, use **F12** for a definition and **⇧F12** for references.

Go uses `gopls`. TypeScript can use a project’s TypeScript 7+ installation. To prevent plugins from running programs from a repository, set `plugins.project_programs` to `false` in `~/.config/ina/config.json5`.

## Adding a plugin

1. Add a crate under this directory that depends on `ina-plugin` and implements its `Plugin` trait. The [Go plugin](go/src/lib.rs) is a working example.
2. Add the crate to the root Cargo dependencies and register it in `built_in` in [src/plugins.rs](../src/plugins.rs).
3. Keep tool discovery and installation in the plugin. Registration and language matching run on the UI thread. Do filesystem and process work in server discovery, respect `Project::trusted`, and use `tools::replace` when installing a verified download.
