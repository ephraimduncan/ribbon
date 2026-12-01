//! Ribbon, an ebook reader.

mod actions;
mod book;
#[cfg(debug_assertions)]
mod demo;
mod fetch;
mod library;
mod reader;
mod state;
mod theme;
mod ui;
mod views;

use rune::{AppSpec, Chrome};
use state::App;

fn main() {
    let spec = AppSpec::<App> {
        min_size: Some((960.0, 600.0)),
        #[cfg(debug_assertions)]
        scenes: &[
            ("first-run", demo::first_run),
            ("empty", demo::empty),
            ("covers", demo::covers),
            ("table", demo::table),
            ("highlights", demo::highlights),
            ("states", demo::states),
        ],
        fonts: &[
            include_bytes!("../assets/fonts/Literata.ttf"),
            include_bytes!("../assets/fonts/Literata-Italic.ttf"),
            include_bytes!("../assets/fonts/Newsreader.ttf"),
            include_bytes!("../assets/fonts/Newsreader-Italic.ttf"),
        ],
        families: ("Literata", "ui-monospace"),
        setup: Some(|s: &mut App, waker| s.waker = Some(waker)),
        poll: Some(|s: &mut App, _, tx| {
            let copied = s.take_in_next();
            if copied && !s.incoming.is_empty() {
                tx.request_poll();
            }
            copied
        }),
        ..AppSpec::new("Ribbon", (1440.0, 900.0), start, views::view)
    };
    rune::App::new(spec)
        .chrome(Chrome { full_size_content: true, traffic_lights: Some((20.0, 20.0)), drag_regions: true })
        .on_open_files(|s: &mut App, paths, _| s.take_in(paths))
        .run();
}

/// A headless run draws a scene, so it must not open the library of the person at the keyboard.
fn start() -> App {
    if rune::tooling::headless_run().is_some() {
        return App::blank(std::env::temp_dir());
    }
    App::launch()
}
