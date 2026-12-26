// Without this, a release build opens a console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod bible;
mod book;
#[cfg(debug_assertions)]
mod demo;
mod fetch;
mod find;
mod hash;
mod keys;
mod library;
mod reader;
mod state;
mod text_search;
mod theme;
mod ui;
mod views;

use rune::{AppSpec, Chrome, MenuItem, Tx};
use state::App;

fn main() {
    #[cfg(debug_assertions)]
    {
        let after = |flag: &str| std::env::args().skip_while(|arg| arg != flag).nth(1);
        if let Some(folder) = after("--survey") {
            return demo::survey(std::path::Path::new(&folder), after("--dump").as_deref());
        }
        if let Some(folder) = after("--search") {
            return demo::search(std::path::Path::new(&folder), &after("--for").unwrap_or_default(), after("--book").and_then(|id| id.parse().ok()));
        }
    }
    let spec = AppSpec::<App> {
        min_size: Some((960.0, 600.0)),
        #[cfg(debug_assertions)]
        scenes: &[
            ("first-run", demo::first_run),
            ("empty", demo::empty),
            ("covers", demo::covers),
            ("table", demo::table),
            ("highlights", demo::highlights),
            ("reader", demo::reader),
            ("book", demo::book),
            ("reader-scroll", demo::reader_scroll),
            ("reader-night", demo::reader_night),
            ("reader-bible", demo::reader_bible),
            ("text", demo::text),
            ("fetch", demo::fetch),
            ("stats", demo::stats),
            ("year", demo::year),
            ("book-stats", demo::book_stats),
            ("states", demo::states),
        ],
        fonts: &[
            include_bytes!("../assets/fonts/Literata.ttf"),
            include_bytes!("../assets/fonts/Literata-Italic.ttf"),
            include_bytes!("../assets/fonts/Newsreader.ttf"),
            include_bytes!("../assets/fonts/Newsreader-Italic.ttf"),
            include_bytes!("../assets/fonts/Inter.ttf"),
            include_bytes!("../assets/fonts/Inter-Italic.ttf"),
        ],
        families: ("Literata", "ui-monospace"),
        setup: Some(|s: &mut App, waker| {
            s.waker = Some(waker);
            s.resume_backup();
            s.keep_text_index();
        }),
        poll: Some(|s: &mut App, clock, tx| {
            let restored = s.finish_restore();
            let copied = s.take_in_next();
            if copied && !s.incoming.is_empty() {
                tx.request_poll();
            }
            let read = s.reader.as_mut().is_some_and(|r| r.tick(clock, tx));
            let fetched = fetch::poll(s);
            let found = find::poll(s);
            let searched = text_search::poll(s, tx);
            let covered = s.cover_news();
            let aged = s.keep_time(tx);
            copied || read || fetched || found || restored || searched || covered || aged || s.backup_news()
        }),
        on_key: Some(keys::on_key),
        ..AppSpec::new("Ribbon", (1440.0, 900.0), start, views::view)
    };
    rune::set_app_icon(include_bytes!("../assets/logo/icon.png")).expect("the app icon is a PNG");
    rune::App::new(spec)
        .chrome(Chrome { full_size_content: true, traffic_lights: Some((20.0, 20.0)), drag_regions: true })
        .menu_item(menu_item("File", "Add Books…", "mod+o", |_, tx| actions::pick_books(tx)))
        .menu_item(menu_item("View", "Actual Size", "mod+0", |s, _| s.set_zoom(1.0)))
        .menu_item(menu_item("View", "Zoom In", "mod+=", |s, _| s.set_zoom(s.zoom + 0.1)))
        .menu_item(menu_item("View", "Zoom Out", "mod+-", |s, _| s.set_zoom(s.zoom - 0.1)))
        .menu_item(MenuItem::separator().menu("View"))
        .menu_item(menu_item("View", "Zen Mode", "mod+shift+f", reader::view::toggle_zen))
        .on_focus(|s: &mut App, focused, tx| {
            if focused {
                s.look_again();
                tx.request_poll();
            }
        })
        .on_open_files(|s: &mut App, paths, _| s.take_in(paths))
        .run();
}

fn menu_item(menu: &str, title: &str, keys: &str, action: fn(&mut App, &mut Tx)) -> MenuItem<App> {
    MenuItem::new(title, action).menu(menu).key_equivalent(keys.parse().expect("a valid shortcut"))
}

fn start() -> App {
    if rune::tooling::headless_run().is_some() {
        return App::blank(std::env::temp_dir());
    }
    App::launch()
}
