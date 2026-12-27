mod first_run;
mod library;
mod sheets;
mod states;
mod passages;
mod stats;
mod year;

pub use stats::Pace;

use crate::library::db::BookRow;
use crate::state::{App, Screen};
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_COVER, face, italic, tabular};
use crate::ui;
use rune::{Color, Curve, Cx, Easing, El, ScrollSpec, SurfaceFit, Tx, col, el, row, text};
use std::f32::consts::FRAC_PI_2;
use std::path::PathBuf;

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    cx.zoom(s.zoom);
    s.scale.set(cx.env().scale);
    let screen = match s.screen {
        Screen::FirstRun => first_run::view(s),
        Screen::Library => library::view(s),
        Screen::Reader => crate::reader::view::view(s, cx),
        Screen::States => states::view(s),
    };
    let mut window = el().key("window").w_full().h_full().fill(Palette::day().wall).child(screen)
        .on_drop_files(|s: &mut App, files: &[PathBuf], _: &mut Tx| s.take_in(files));
    if s.screen == Screen::Reader {
        window = window.children(news(s));
    }
    if let Some(dialog) = crate::find::view(s) {
        window = window.child(dialog);
    }
    if let Some(dialog) = crate::fetch::view(s) {
        window = window.child(dialog);
    }
    if let Some(sheet) = &s.sheet {
        window = window.child(sheets::view(s, sheet));
    }
    window.children(library::carried(s))
}

pub fn notice(s: &App) -> Option<El> {
    Some(message("notice", s.notice.as_ref()?, theme::ribbon(), |s| s.notice = None))
}

/// The whole message, with a cross that removes it.
fn message(key: &str, words: &str, ink: Color, remove: fn(&mut App)) -> El {
    let p = Palette::day();
    let words = text(words).font(face(12.0, 400.0, 16.0)).color(ink).wrap_anywhere();
    let close = ui::pressable(row().key(format!("{key}-close")).role("button").label("Remove the message").size(24.0, 24.0).my(-4.0).center().radius(RADIUS_CONTROL).hover_fill(p.plinth).child(ui::cross(p.label))).focus_ring(2.0, 0.0, p.ink);
    row().key(key).max_w(720.0).gap(8.0).items_start()
        .child(col().shrink().min_w(0.0).max_h(104.0).child(words).scroll(ScrollSpec::default()))
        .child(close.on_press(remove))
}

pub fn copying(s: &App) -> Option<String> {
    (!s.incoming.is_empty()).then(|| format!("Copying {} of {}…", s.incoming_total - s.incoming.len() + 1, s.incoming_total))
}

/// What the toolbar of the library shows, on a card over the open book.
fn news(s: &App) -> Option<El> {
    let p = Palette::day();
    let added = match s.added.as_slice() {
        [] => None,
        [id] => s.book(*id).map(|book| format!("Ribbon added {} to your library.", book.title)),
        many => Some(format!("Ribbon added {} books to your library.", many.len())),
    };
    let state = match copying(s) {
        Some(words) => Some(text(words).key("copying").font(tabular(face(12.0, 400.0, 16.0))).color(p.ink)),
        None => added.map(|words| message("added", &words, p.ink, |s| s.added.clear())),
    };
    let lines: Vec<El> = state.into_iter().chain(notice(s)).collect();
    if lines.is_empty() {
        return None;
    }
    let card = col().key("news").shrink().min_w(0.0).px(16.0).py(12.0).gap(12.0).radius(8.0).fill(p.wall).children(lines);
    let card = theme::floating().into_iter().fold(card, El::box_shadow);
    Some(row().pin(Some(0.0), None, Some(0.0), Some(44.0)).px(24.0).justify_center().child(card))
}

pub fn cover(s: &App, book: &BookRow, w: f32, h: f32, lifted: bool) -> El {
    let p = Palette::day();
    let layer = || el().absolute(0.0, 0.0).size(w, h).radius(RADIUS_COVER);
    let mut frame = el().size(w, h).radius(RADIUS_COVER);
    if lifted {
        let near = theme::cover_shadow(true).into_iter().fold(layer(), El::box_shadow).group_opacity(0.0, 1.0);
        let ease = Curve::tween(0.15, Easing::EASE_OUT);
        frame = theme::cover_shadow(false).into_iter().fold(frame, El::box_shadow).hover_group().hover_motion(ease, ease).child(near);
    }
    let face = match s.cover(book, w, h) {
        Some(pixels) => el().size(w, h).pixels_fit(&pixels, SurfaceFit::Fill).clip_rounded(RADIUS_COVER),
        None => stand_in(&book.title, &book.author, w, h).fill(p.plinth).radius(RADIUS_COVER),
    };
    let hinge = (w >= 90.0).then(|| el().absolute(0.0, 0.0).size((w * 0.05).round(), h).corners([RADIUS_COVER, 0.0, 0.0, RADIUS_COVER]).linear_gradient(FRAC_PI_2, theme::spine()));
    frame.child(face).children(hinge).child(layer().box_shadow(theme::cover_edge()))
}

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

fn local(seconds: i64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::from_timestamp(seconds, 0).map(|t| t.with_timezone(&chrono::Local))
}

pub fn full_day(seconds: i64) -> String {
    local(seconds).map(|t| t.format("%-d %B %Y").to_string()).unwrap_or_default()
}

/// The day, with its year if that is not the year of today.
pub fn day(seconds: i64) -> String {
    use crate::hash::FastMap;
    use chrono::Datelike;
    use std::cell::RefCell;
    thread_local! {
        static DAYS: RefCell<FastMap<(i64, i32), String>> = RefCell::new(FastMap::default());
    }
    let this_year = local(crate::state::now()).map_or(0, |t| t.year());
    DAYS.with_borrow_mut(|cache| {
        if let Some(s) = cache.get(&(seconds, this_year)) {
            return s.clone();
        }
        if cache.len() >= 4096 {
            cache.clear();
        }
        let s = local(seconds).map(|t| t.format(if t.year() == this_year { "%-d %B" } else { "%-d %B %Y" }).to_string()).unwrap_or_default();
        cache.insert((seconds, this_year), s.clone());
        s
    })
}

pub fn stamp(seconds: i64, now: i64) -> String {
    match (local(seconds), local(now)) {
        (Some(then), Some(now)) if then.date_naive() == now.date_naive() => then.format("%H:%M").to_string(),
        (Some(then), Some(now)) => short_day(then.date_naive(), now.date_naive()),
        _ => String::new(),
    }
}

/// The day, with its year if that is not the year of today.
fn short_day(day: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    day.format(if day.year() == today.year() { "%-d %b" } else { "%-d %b %Y" }).to_string()
}

pub fn time_left(minutes: u32) -> String {
    match minutes {
        0 => String::new(),
        m if m < 90 => format!("about {} left", plural(m as usize, "minute", "minutes")),
        m => format!("about {} hours left", (u64::from(m) + 30) / 60),
    }
}
