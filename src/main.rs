//! Ina: a small native code viewer.

mod app;
mod comments;
mod config;
mod doc;
mod edit;
mod file_icons;
mod files;
#[cfg(test)]
mod e2e;
mod fuzzy;
mod git;
mod lsp;
mod marks;
mod nav;
mod offsets;
mod palette;
mod paths;
mod plugins;
mod review;
mod save;
mod search;
mod settings;
mod shell;
mod switching;
mod terminal;
mod theme;
mod ui;
mod updates;
mod view;
mod workspace;

use std::path::PathBuf;

use app::App;
use rune::{AppSpec, Chrome, CloseResponse, QuitResponse};

fn folders() -> Vec<PathBuf> {
    std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_dir()).collect()
}

pub fn build() -> rune::App<App> {
    let mut spec = AppSpec::new("Ina", (1280.0, 820.0), App::new, view::view);
    spec.min_size = Some((560.0, 360.0));
    spec.setup = Some(|a, waker| a.start(waker, &folders()));
    spec.poll = Some(|a, clock, tx| a.poll(clock, tx));
    spec.on_key = Some(|a, ev, tx| a.key(ev, tx));
    let mut app = rune::App::new(spec).on_placement(|a, p, tx| a.placed(p, tx));
    // Where it was last time, full screen or not.
    if let Some(f) = config::load_state().window {
        app = app.window_placement(f.placement());
    }
    app
        // In the app menu, under About, as in every Mac app.
        .menu_item(rune::MenuItem::separator())
        .menu_item(rune::MenuItem::new("Settings…", |a: &mut App, tx| {
            a.perform(settings::keymap::Action::Settings, tx);
        }).key_equivalent("cmd+comma".parse().expect("valid settings shortcut")).keys_first())
        .menu_item(rune::MenuItem::new("Check for Updates…", |a: &mut App, tx| {
            a.perform(settings::keymap::Action::CheckForUpdates, tx);
        }))
        .menu_item(rune::MenuItem::new("Close Tab", |a: &mut App, tx| {
            a.perform(settings::keymap::Action::CloseTab, tx);
        }).menu("File").key_equivalent("cmd+w".parse().expect("valid close shortcut")).keys_first())
        .chrome(Chrome { traffic_lights: Some((14.0, 11.0)), drag_regions: true, ..Chrome::DEFAULT })
        // A settings file behind a link isn't watched, so look when the window comes back.
        // Leaving it saves what was typed, with auto save on.
        .on_focus(|a, on, _| if on { a.reload_settings() } else { a.auto_save_all() })
        .on_open_files(|a, paths, _| {
            for p in paths.iter().filter(|p| p.is_dir()) {
                a.open_project(p.clone(), Some(p.clone()));
            }
        })
        .on_modifiers(|a, mods, tx| a.modifiers(mods, tx))
        .on_ime(|a, i, tx| a.ime(i, tx))
        .on_close_request(|a, tx| if a.may_quit(tx) { CloseResponse::Close } else { CloseResponse::Defer })
        .on_quit_request(|a, tx| if a.may_quit(tx) { QuitResponse::Quit } else { QuitResponse::Defer })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "plugin") {
        let code = plugins::command(&args[1..], &plugins::built_in(), &mut std::io::stdin().lock(), &mut std::io::stdout());
        std::process::exit(code);
    }
    // Outside Ina.app, as with `cargo run`, there's no bundle to take the Dock's icon from.
    if !std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/")) {
        rune::set_app_icon(include_bytes!("../assets/Ina.icns").as_slice()).ok();
    }
    build().run();
}
