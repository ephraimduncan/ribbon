//! What the window shows for each state of the app.

mod first_run;
mod library;
mod sheets;
mod states;
mod stats;

pub use stats::Pace;

use crate::library::db::BookRow;
use crate::state::{App, Screen};
use crate::theme::{self, Palette, RADIUS_COVER, face, italic};
use rune::{Curve, Cx, Easing, El, SurfaceFit, Tx, col, el, text};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    cx.zoom(s.zoom);
    let screen = match s.screen {
        Screen::FirstRun => first_run::view(s),
        Screen::Library => library::view(s),
        Screen::Reader => crate::reader::view::view(s, cx),
        Screen::States => states::view(s),
    };
    let mut window = el().key("window").w_full().h_full().fill(Palette::day().wall).child(screen)
        .on_drop_files(|s: &mut App, files: &[PathBuf], _: &mut Tx| s.take_in(files));
    if let Some(dialog) = crate::find::view(s) {
        window = window.child(dialog);
    }
    if let Some(dialog) = crate::fetch::view(s) {
        window = window.child(dialog);
    }
    if let Some(sheet) = &s.sheet {
        window = window.child(sheets::view(s, sheet));
    }
    window
}

/// A book's cover at a size, or the designed stand-in when the file has none.
pub fn cover(s: &App, book: &BookRow, w: f32, h: f32, lifted: bool) -> El {
    let p = Palette::day();
    let layer = || el().absolute(0.0, 0.0).size(w, h).radius(RADIUS_COVER);
    let mut frame = el().size(w, h).radius(RADIUS_COVER);
    if lifted {
        // The deeper shadow is a layer of its own under the picture, so that it can fade in.
        let near = theme::cover_shadow(true).into_iter().fold(layer(), El::box_shadow).group_opacity(0.0, 1.0);
        let ease = Curve::tween(0.15, Easing::EASE_OUT);
        frame = theme::cover_shadow(false).into_iter().fold(frame, El::box_shadow).hover_group().hover_motion(ease, ease).child(near);
    }
    let face = match s.cover(book) {
        Some(pixels) => el().size(w, h).pixels_fit(&pixels, SurfaceFit::Fill).clip_rounded(RADIUS_COVER),
        None => stand_in(&book.title, &book.author, w, h).fill(p.plinth).radius(RADIUS_COVER),
    };
    // A thumbnail in a list is too small for a hinge.
    let hinge = (w >= 90.0).then(|| el().absolute(0.0, 0.0).size((w * 0.05).round(), h).corners([RADIUS_COVER, 0.0, 0.0, RADIUS_COVER]).linear_gradient(FRAC_PI_2, theme::spine()));
    frame.child(face).children(hinge).child(layer().box_shadow(theme::cover_edge()))
}

/// The cover of a book that has none: its title at the top and its author at the foot.
pub fn stand_in(title: &str, author: &str, w: f32, h: f32) -> El {
    let p = Palette::day();
    if w < 90.0 {
        return el().size(w, h);
    }
    let (pad, title_face, author_face) = if w >= 150.0 { (14.0, face(17.0, 500.0, 21.0), italic(11.0, 14.0)) } else { (9.0, face(12.0, 500.0, 15.0), italic(9.0, 12.0)) };
    col().size(w, h).padding(pad).justify_between()
        .child(text(title).font(title_face).color(p.ink).w_full().wrap().max_lines(6))
        .child(text(author).font(author_face).color(p.label).w_full().wrap().max_lines(2))
}

pub fn megabytes(bytes: u64) -> String {
    const MB: f64 = 1_000_000.0;
    match bytes as f64 {
        b if b >= 10.0 * MB => format!("{:.0} MB", b / MB),
        b if b >= MB => format!("{:.1} MB", b / MB),
        b => format!("{:.0} KB", (b / 1000.0).max(1.0)),
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "12 March": the day a highlight was made.
pub fn day(seconds: i64) -> String {
    use crate::hash::FastMap;
    use std::cell::RefCell;
    thread_local! {
        static DAYS: RefCell<FastMap<i64, String>> = RefCell::new(FastMap::default());
    }
    DAYS.with_borrow_mut(|cache| {
        if let Some(s) = cache.get(&seconds) {
            return s.clone();
        }
        if cache.len() >= 4096 {
            cache.clear();
        }
        let s = chrono::DateTime::from_timestamp(seconds, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%-d %B").to_string())
            .unwrap_or_default();
        cache.insert(seconds, s.clone());
        s
    })
}

/// When something happened, short: "14:05" for a time today, and "1 Dec" for a day before.
pub fn stamp(seconds: i64, now: i64) -> String {
    let local = |seconds: i64| chrono::DateTime::from_timestamp(seconds, 0).map(|t| t.with_timezone(&chrono::Local));
    match (local(seconds), local(now)) {
        (Some(then), Some(now)) if then.date_naive() == now.date_naive() => then.format("%H:%M").to_string(),
        (Some(then), _) => then.format("%-d %b").to_string(),
        _ => String::new(),
    }
}

pub fn time_left(minutes: u32) -> String {
    match minutes {
        0 => String::new(),
        m if m < 90 => format!("about {} left", plural(m as usize, "minute", "minutes")),
        m => format!("about {} hours left", (u64::from(m) + 30) / 60),
    }
}
