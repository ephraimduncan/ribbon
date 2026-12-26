use super::cover;
use super::stats::{bars, dash, day_as, figure, grouped, small, span, tally};
use crate::bible::view::icon_button;
use crate::hash::FastMap;
use crate::library::db::{BookId, BookRow, Read, Status, day_of};
use crate::state::{App, Sheet};
use crate::theme::{Palette, face, tabular, tracked};
use crate::ui;
use chrono::{Datelike, NaiveDate};
use rune::{El, col, row, text};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// The last year with reading, or the year of today.
pub fn latest(s: &App) -> i32 {
    year_of(s.data.reading.last().map_or_else(|| day_of(s.time()), |read| read.day))
}

pub fn page(s: &App, year: i32, p: &Palette) -> El {
    let today = day_of(s.time());
    let days = new_year(year)..new_year(year + 1);
    let reading: Vec<&Read> = s.data.reading.iter().filter(|read| days.contains(&read.day)).collect();
    let page = col().key(format!("year-{year}")).w_full().pb(56.0).gap(40.0).child(head(s, year, p));
    if reading.is_empty() {
        return page.child(text(format!("Ribbon counted no reading in {year}.")).font(face(13.0, 400.0, 19.0)).color(p.label));
    }

    let mut by_book: FastMap<BookId, Vec<&Read>> = FastMap::default();
    for read in &s.data.reading {
        by_book.entry(read.book).or_default().push(read);
    }
    let (mut finished, mut others) = (Vec::new(), Vec::new());
    for (id, reads) in &by_book {
        let seconds: i64 = reads.iter().filter(|read| days.contains(&read.day)).map(|read| read.seconds).sum();
        let Some(book) = s.book(*id).filter(|_| seconds > 0) else { continue };
        match end_day(reads).filter(|day| book.status == Status::Finished && days.contains(day)) {
            Some(day) => finished.push((day, book)),
            None => others.push((seconds, book)),
        }
    }
    finished.sort_by_key(|(day, book)| (*day, book.id));
    others.sort_by_key(|(seconds, book)| (Reverse(*seconds), book.id));

    let read = tally(reading.iter().copied());
    let mut by_day: BTreeMap<i32, i64> = BTreeMap::new();
    for read in &reading {
        *by_day.entry(read.day).or_default() += read.seconds;
    }
    let (longest, most) = by_day.into_iter().max_by_key(|(_, seconds)| *seconds).unwrap_or_default();
    let highlights = s.data.highlights.iter().filter(|highlight| days.contains(&day_of(highlight.created))).count();
    let figures = row().w_full().max_w(752.0).flex_wrap().gaps(28.0, 48.0)
        .child(figure("Books finished", finished.len().to_string(), p))
        .child(figure("Time read", span(read.seconds), p))
        .child(figure("Words read", grouped(read.words), p))
        .child(figure("Days read", read.days.len().to_string(), p))
        .child(figure(&format!("Longest day, {}", date(longest)), span(most), p))
        .child(figure("Most days in a row", longest_run(&read.days).to_string(), p))
        .child(figure("Highlights", highlights.to_string(), p))
        .child(figure("Words a minute", dash(read.speed()), p));

    let finished = finished.into_iter().map(|(day, book)| tile(s, book, date(day), p)).collect();
    let others = others.into_iter().map(|(seconds, book)| tile(s, book, span(seconds), p)).collect();
    page.child(figures)
        .child(weeks(s, year, &reading, today, p))
        .children(section("Finished", finished, p))
        .children(section("Also read", others, p))
}

fn head(s: &App, year: i32, p: &Palette) -> El {
    let years: BTreeSet<i32> = s.data.reading.iter().map(|read| year_of(read.day)).collect();
    let step = |key: &'static str, label: &'static str, arrow: El, to: Option<&i32>| {
        let button = icon_button(key, label, arrow, p);
        match to.copied() {
            Some(to) => button.on_press(move |s: &mut App| {
                s.year = Some(to);
                s.pointed = None;
            }),
            None => button.opacity(0.35).inert(),
        }
    };
    let title = row().h(36.0).gap(12.0).center_y().child(text(format!("{year} in books")).font(tracked(face(30.0, 400.0, 36.0), -0.015)).color(p.ink));
    if years.iter().all(|other| *other == year) {
        return title;
    }
    title.child(row().gap(2.0)
        .child(step("year-before", "Previous year", ui::back_arrow(p.label), years.range(..year).next_back()))
        .child(step("year-after", "Next year", ui::forward_arrow(p.label), years.range(year + 1..).next())))
}

fn weeks(s: &App, year: i32, reading: &[&Read], today: i32, p: &Palette) -> El {
    let first = new_year(year);
    let began = s.data.reading.first().map_or(today, |read| read.day);
    let mut weeks: Vec<(i32, Option<i64>)> = (first..new_year(year + 1)).step_by(7).map(|day| (day, (day <= today && began < day + 7).then_some(0))).collect();
    for read in reading {
        if let Some((_, Some(seconds))) = usize::try_from((read.day - first) / 7).ok().and_then(|week| weeks.get_mut(week)) {
            *seconds += read.seconds;
        }
    }
    let total: i64 = weeks.iter().filter_map(|week| week.1).sum();
    let read = weeks.iter().filter(|week| week.1 > Some(0)).count().max(1) as i64;
    let pointed = s.pointed.filter(|_| s.sheet.is_none());
    let said = match pointed.and_then(|day| weeks.iter().find(|week| week.0 == day)) {
        Some((day, seconds)) => text(format!("{} to {} · {}", date(*day), date((day + 6).min(new_year(year + 1) - 1)), span(seconds.unwrap_or(0)))).color(p.ink),
        None => text(format!("{} · {} in a week of reading", span(total), span(total / read))).color(p.label),
    };
    let months = weeks.iter().map(|(day, _)| {
        let month = (*day..day + 7).filter_map(NaiveDate::from_num_days_from_ce_opt).find(|date| date.day() == 1 && date.year() == year);
        let name = month.map(|date| text(date.format("%b").to_string()).font(small()).color(p.label).nowrap());
        let cell = row().grow(1.0).min_w(0.0).h(14.0);
        if *day == first { cell.children(name) } else { cell.justify_center().children(name) }
    });
    bars("Each week", &weeks, today - (today - first).rem_euclid(7), pointed, months, said, p)
}

fn section(name: &str, books: Vec<El>, p: &Palette) -> Option<El> {
    if books.is_empty() {
        return None;
    }
    Some(col().gap(20.0)
        .child(text(name).font(face(15.0, 500.0, 20.0)).color(p.ink))
        .child(row().w_full().flex_wrap().gaps(28.0, 28.0).children(books)))
}

fn tile(s: &App, book: &BookRow, about: String, p: &Palette) -> El {
    let id = book.id;
    let picture = ui::pressable(cover(s, book, 124.0, 186.0, true)).role("button").label(book.title.clone()).focus_ring(2.0, 2.0, p.ink)
        .on_press(move |s: &mut App| s.sheet = Some(Sheet::Stats(id)));
    let caption = col().gap(2.0)
        .child(text(&book.title).font(face(13.0, 500.0, 18.0)).color(p.ink).w_full().truncate().a11y_hidden())
        .child(text(about).font(tabular(face(12.0, 400.0, 16.0))).color(p.label));
    col().key(format!("year-book-{id}")).w(124.0).gap(12.0).child(picture).child(caption)
}

/// The day on which the reader came to the end of a book, from its reading in the sequence of the days.
/// A later look into the book adds only a few words, so it does not move the day.
fn end_day(reading: &[&Read]) -> Option<i32> {
    let all: i64 = reading.iter().map(|read| read.words).sum();
    let mut words = 0;
    let last = reading.iter().find(|read| {
        words += read.words;
        words * 100 >= all * 99
    });
    last.map(|read| read.day)
}

fn longest_run(days: &BTreeSet<i32>) -> usize {
    let mut run = 0;
    days.iter().map(|day| {
        run = if days.contains(&(day - 1)) { run + 1 } else { 1 };
        run
    }).max().unwrap_or(0)
}

/// The page names the year.
fn date(day: i32) -> String {
    day_as(day, "%-d %b")
}

fn year_of(day: i32) -> i32 {
    NaiveDate::from_num_days_from_ce_opt(day).map_or(0, |date| date.year())
}

fn new_year(year: i32) -> i32 {
    NaiveDate::from_ymd_opt(year, 1, 1).map_or(0, |date| date.num_days_from_ce())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_into_a_finished_book_does_not_move_its_last_day() {
        let read = |day, words| Read { book: 1, day, seconds: 60, words };
        let (first, last, later) = (read(10, 40_000), read(12, 30_000), read(400, 200));
        assert_eq!(end_day(&[&first, &last, &later]), Some(12));
        assert_eq!(end_day(&[&first, &last]), Some(12));
        assert_eq!(end_day(&[]), None);
    }

    #[test]
    fn the_longest_run_counts_days_without_a_gap() {
        assert_eq!(longest_run(&BTreeSet::from([1, 2, 5, 6, 7, 9])), 3);
        assert_eq!(longest_run(&BTreeSet::new()), 0);
    }
}
