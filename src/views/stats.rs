//! Reading statistics: how long, how fast and how often, for the whole library and for one
//! book. The reader counts the time from one move through a book to the next.

use super::cover;
use crate::actions;
use crate::hash::FastMap;
use crate::library::db::{BookId, BookRow, Read, day_of};
use crate::state::{App, Sheet};
use crate::theme::{self, Palette, face, italic, tabular, tracked};
use crate::ui;
use rune::memo::memo;
use rune::{El, GrowthSpec, ScrollSpec, col, el, row, text};
use std::borrow::Cow;
use std::collections::BTreeSet;

/// What some days of reading add up to.
#[derive(Default)]
struct Tally {
    seconds: i64,
    words: i64,
    days: BTreeSet<i32>,
}

fn tally<'a>(reading: impl IntoIterator<Item = &'a Read>) -> Tally {
    reading.into_iter().fold(Tally::default(), |mut all, read| {
        all.seconds += read.seconds;
        all.words += read.words;
        all.days.insert(read.day);
        all
    })
}

impl Tally {
    /// Words a minute, once there is a minute of reading to measure.
    fn speed(&self) -> Option<i64> {
        (self.seconds >= 60 && self.words > 0).then(|| self.words * 60 / self.seconds)
    }
}

/// The words a minute that tell how long a book takes: the reader's own in that book once
/// ten minutes of it are counted, else the reader's own in the whole library, else 250.
pub struct Pace {
    books: FastMap<BookId, i64>,
    library: i64,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace { books: FastMap::default(), library: 250 }
    }
}

impl Pace {
    pub fn of(reading: &[Read]) -> Pace {
        let mut total_seconds = 0i64;
        let mut total_words = 0i64;
        let mut by_book: FastMap<BookId, (i64, i64)> = FastMap::default();
        for read in reading {
            total_seconds += read.seconds;
            total_words += read.words;
            let entry = by_book.entry(read.book).or_insert((0, 0));
            entry.0 += read.seconds;
            entry.1 += read.words;
        }
        let library = if total_seconds >= 60 && total_words > 0 { total_words * 60 / total_seconds } else { 250 };
        let books = by_book
            .into_iter()
            .filter_map(|(book, (seconds, words))| (seconds >= 600 && words > 0).then(|| (book, words * 60 / seconds)))
            .collect();
        Pace { books, library }
    }

    /// How long the whole book takes at that pace, where its words are counted.
    pub fn time_to_read(&self, book: &BookRow) -> Option<String> {
        let speed = self.books.get(&book.id).copied().unwrap_or(self.library);
        (book.words > 0).then(|| span(book.words as i64 * 60 / speed.max(1)))
    }
}

/// "2 h 5 min", "42 min" or "under a minute".
fn span(seconds: i64) -> String {
    match seconds / 60 {
        0 if seconds == 0 => "0 min".into(),
        0 => "under a minute".into(),
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// The time read in all, short enough for the sidebar: "12 h" or "40 min".
pub fn hours_from_seconds(seconds: i64) -> String {
    match seconds / 60 {
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h", minutes / 60),
    }
}

/// "1 Dec": a day as `Read::day` counts them.
fn date(day: i32) -> String {
    chrono::NaiveDate::from_num_days_from_ce_opt(day).map(|date| date.format("%-d %b").to_string()).unwrap_or_default()
}

/// "12,345".
fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(n < 0));
    if n < 0 {
        out.push('-');
    }
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn dash<T: ToString>(value: Option<T>) -> String {
    value.map_or("—".into(), |value| value.to_string())
}

fn figure(name: &str, value: String, p: &Palette) -> El {
    col().w(152.0).gap(2.0)
        .child(text(value).font(tabular(tracked(face(24.0, 500.0, 30.0), -0.01))).color(p.ink))
        .child(text(name).font(italic(12.0, 16.0)).color(p.label))
}

/// "1 h", "1 h 30" or "20 min": a length of time, short enough to stand beside a line of a chart.
fn brief(seconds: i64) -> String {
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes}"),
    }
}

/// The time read on each of the last thirty days, as a bar for each day.
///
/// The top of the chart is a round length of time, with a line there and at half of it. Today
/// is in the ribbon's red. The day under the pointer is spelled out over the chart, and the
/// other days step back.
fn chart<'a>(reading: impl IntoIterator<Item = &'a Read>, today: i32, pointed: Option<i32>, p: &Palette) -> El {
    const DAYS: usize = 30;
    let mut seconds = [0i64; DAYS];
    for read in reading {
        if let Some(day) = usize::try_from(today - read.day).ok().and_then(|ago| seconds.get_mut((DAYS - 1).checked_sub(ago)?)) {
            *day += read.seconds;
        }
    }
    chart_days(&seconds, today, pointed, p)
}

fn chart_days(seconds: &[i64; 30], today: i32, pointed: Option<i32>, p: &Palette) -> El {
    const DAYS: usize = 30;
    const HEIGHT: f32 = 120.0;
    const GUTTER: f32 = 56.0;
    let day_of = |i: usize| today - (DAYS - 1 - i) as i32;
    let most = seconds.iter().copied().max().unwrap_or(0);
    let top = [10, 20, 30, 60, 90, 120, 180, 240, 360, 480, 720, 1440].into_iter().map(|minutes| minutes * 60).find(|top| *top >= most).unwrap_or(most);
    let small = tabular(face(11.0, 400.0, 14.0));

    let bars = seconds.iter().enumerate().map(|(i, read)| {
        let day = day_of(i);
        let bar = match *read {
            // A day with no reading keeps its place on the line as a dot.
            0 => el().size(3.0, 3.0).radius(1.5).mb(3.0).fill(p.leader),
            read => el().w_full().max_w(14.0).h((HEIGHT * read as f32 / top as f32).max(3.0)).corners([3.0, 3.0, 0.0, 0.0]).fill(if day == today { theme::ribbon() } else { p.ink }),
        };
        let apart = pointed.is_some_and(|pointed| pointed != day);
        col().grow(1.0).min_w(0.0).h(HEIGHT).px(2.0).justify_end().items_center()
            .child(bar.opacity(if apart { 0.28 } else { 1.0 }))
            .on_hover_change(move |s: &mut App, over, _| {
                if over {
                    s.pointed = Some(day);
                } else if s.pointed == Some(day) {
                    s.pointed = None;
                }
            })
    });
    let line = |from_top: f32| el().absolute(0.0, from_top).w_full().h(1.0).fill(p.hairline);
    let plot = el().grow(1.0).min_w(0.0).h(HEIGHT)
        .child(line(0.0))
        .child(line(HEIGHT / 2.0))
        .child(row().w_full().h(HEIGHT).border_sides([0.0, 0.0, 1.0, 0.0], p.leader).border_layout().children(bars));
    let scale = el().w(GUTTER).h(HEIGHT)
        .child(text(brief(top)).font(small).color(p.label).absolute(10.0, -7.0))
        .child(text(brief(top / 2)).font(small).color(p.label).absolute(10.0, HEIGHT / 2.0 - 7.0));
    // A date under the first day of each week back from today.
    let dates = (0..DAYS).map(|i| {
        let cell = row().grow(1.0).min_w(0.0).h(14.0);
        match DAYS - 1 - i {
            0 => cell.justify_end().child(text("Today").font(small).color(p.ink).nowrap()),
            ago if ago % 7 == 0 => cell.justify_center().child(text(date(day_of(i))).font(small).color(p.label).nowrap()),
            _ => cell,
        }
    });
    let total: i64 = seconds.iter().sum();
    let days_read = seconds.iter().filter(|read| **read > 0).count().max(1) as i64;
    let said = match pointed.and_then(|day| Some((day, *seconds.get(usize::try_from(day - day_of(0)).ok()?)?))) {
        Some((day, read)) => text(format!("{} · {}", weekday(day), span(read))).color(p.ink),
        None if total == 0 => text("No reading counted yet").color(p.label),
        None => text(format!("{} · {} on a day of reading", span(total), span(total / days_read))).color(p.label),
    };
    col().gap(12.0)
        .child(row().h(16.0).pr(GUTTER).justify_between().center_y()
            .child(text("Last 30 days").font(italic(12.0, 16.0)).color(p.label))
            .child(said.font(tabular(face(12.0, 400.0, 16.0)))))
        .child(row().child(plot).child(scale))
        .child(row().pr(GUTTER).children(dates))
}

/// "Sat 14 Mar": a day as `Read::day` counts them, with its day of the week.
fn weekday(day: i32) -> String {
    chrono::NaiveDate::from_num_days_from_ce_opt(day).map(|date| date.format("%a %-d %b").to_string()).unwrap_or_default()
}

/// The page of the whole library.
pub fn page(s: &App, p: &Palette) -> El {
    let today = day_of(s.time());
    let st = s.stats_view(today);
    let total_rows = 1 + st.books.len();
    let list = col()
        .key("stats-rows")
        .w_full()
        .pb(56.0)
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(st.rev)
        .virtual_rows(
            total_rows,
            44.0,
            move |s: &App, i| {
                if i == 0 {
                    return Cow::Borrowed("stats-head");
                }
                let st = s.stats_view(today);
                let id = st.books.get(i - 1).and_then(|b| s.data.books.get(b.book_idx)).map_or(i as i64, |b| b.id);
                Cow::Owned(format!("stats-{id}"))
            },
            move |s: &App, i| stats_row(s, i, today),
        );
    super::library::main("stats", 28.0)
        .child(row().key("toolbar").h(32.0).center_y().window_drag().child(text("Statistics").font(face(15.0, 600.0, 20.0)).color(p.ink)))
        .child(col().w_full().grow(1.0).min_h(0.0).child(list).scroll(ScrollSpec::default()))
}

fn stats_row(s: &App, i: usize, today: i32) -> El {
    let p = Palette::day();
    let st = s.stats_view(today);
    if i == 0 {
        let figures = memo("stats-figures", st.rev, || {
            let speed = (st.total_seconds >= 60 && st.total_words > 0).then(|| st.total_words * 60 / st.total_seconds);
            let time = row().gap(48.0)
                .child(figure("Time read", span(st.total_seconds), &p))
                .child(figure("Today", span(st.today_seconds), &p))
                .child(figure("Last 7 days", span(st.week_seconds), &p))
                .child(figure("Days in a row", st.streak.to_string(), &p));
            let pace = row().gap(48.0)
                .child(figure("Words a minute", dash(speed), &p))
                .child(figure("Words read", grouped(st.total_words), &p))
                .child(figure("Days read", st.total_days.to_string(), &p))
                .child(figure("Books finished", st.finished.to_string(), &p));
            col().gap(28.0).child(time).child(pace)
        });
        let foot = memo("stats-table-head", st.books.is_empty(), || {
            if st.books.is_empty() {
                return text("Ribbon counts the time from one page turn to the next. Read for a while, and the figures of each book show here.").font(face(13.0, 400.0, 19.0)).color(p.label).w(520.0).wrap();
            }
            let head = |name: &str, width: f32| text(name).font(italic(13.0, 16.0)).color(p.label).w(width);
            row().h(30.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
                .child(text("Book").font(italic(13.0, 16.0)).color(p.label).grow(1.0).min_w(0.0))
                .child(head("Time", 120.0))
                .child(head("Words a minute", 130.0))
                .child(head("Words", 100.0))
                .child(head("Days", 64.0))
                .child(head("Progress", 84.0))
                .child(head("Last read", 84.0))
        });
        return col().w_full().gap(40.0).child(figures).child(chart_days(&st.days_30, today, s.pointed, &p)).child(foot);
    }
    let Some(stat) = st.books.get(i - 1) else { return el() };
    let book = &s.data.books[stat.book_idx];
    let id = book.id;
    memo(format!("stats-{id}"), st.rev, || {
        let speed = (stat.seconds >= 60 && stat.words > 0).then(|| stat.words * 60 / stat.seconds);
        let cell = |value: String, width: f32| text(value).font(tabular(face(13.0, 400.0, 16.0))).color(p.label).w(width);
        row().key(format!("stats-{id}")).role("row").h(44.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline).hover_fill(p.hover())
            .child(row().grow(1.0).min_w(0.0).gap(12.0).pr(12.0).center_y()
                .child(cover(s, book, 20.0, 30.0, false))
                .child(text(&book.title).font(face(13.0, 500.0, 16.0)).color(p.ink).shrink().truncate()))
            .child(cell(span(stat.seconds), 120.0))
            .child(cell(dash(speed), 130.0))
            .child(cell(grouped(stat.words), 100.0))
            .child(cell(stat.days.to_string(), 64.0))
            .child(cell(format!("{:.0}%", book.progress * 100.0), 84.0))
            .child(cell(stat.last_day.map(date).unwrap_or_default(), 84.0))
            .on_press(move |s: &mut App| s.sheet = Some(Sheet::Stats(id)))
    })
}

/// The sheet of one book.
pub fn sheet(s: &App, id: BookId) -> El {
    let p = Palette::day();
    let Some(book) = s.book(id) else { return el() };
    let today = day_of(s.time());
    let reading: Vec<&Read> = s.data.reading.iter().filter(|read| read.book == id).collect();
    let read = tally(reading.iter().copied());
    let about = row().gap(16.0)
        .child(cover(s, book, 56.0, 84.0, false))
        .child(col().grow(1.0).min_w(0.0).gap(2.0).pt(2.0)
            .child(text(&book.title).font(tracked(face(20.0, 500.0, 26.0), -0.01)).color(p.ink).w_full().wrap().max_lines(2))
            .child(text(&book.author).font(face(13.0, 400.0, 18.0)).color(p.label))
            .child(text(format!("{:.0}% read", book.progress * 100.0)).font(tabular(face(12.0, 400.0, 18.0))).color(p.label)));
    // The library keeps the time left at 250 words a minute. The reader's own speed is truer.
    let left = read.speed().filter(|_| book.reading.minutes_left > 0).map(|speed| span(i64::from(book.reading.minutes_left) * 250 * 60 / speed.max(1)));
    let days = |day: Option<&i32>| dash(day.map(|day| date(*day)));
    let figures = row().w_full().flex_wrap().gaps(28.0, 24.0)
        .child(figure("Time read", span(read.seconds), &p))
        .child(figure("Words a minute", dash(read.speed()), &p))
        .child(figure("Words read", grouped(read.words), &p))
        .child(figure("Days read", read.days.len().to_string(), &p))
        .child(figure("First read", days(read.days.first()), &p))
        .child(figure("Last read", days(read.days.last()), &p))
        .child(figure("Time left at your speed", dash(left), &p))
        .child(figure("The whole book", dash(s.index.pace.time_to_read(book)), &p));
    let close = ui::button("close-stats", "Close", s).on_press(|s: &mut App| s.sheet = None);
    // Over the reader, the book is open already.
    let buttons = if s.reader.is_some() {
        row().justify_end().child(close.default_button())
    } else {
        row().gap(12.0).justify_end().child(close).child(ui::primary("open-book", "Open").default_button().on_press(move |s: &mut App| {
            s.sheet = None;
            actions::open(s, id);
        }))
    };
    ui::sheet("book-stats", 560.0, col().gap(28.0).child(about).child(figures).child(chart(reading, today, s.pointed, &p)).child(buttons))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_book_takes_its_words_at_the_readers_own_pace() {
        let read = |book, seconds, words| Read { book, day: 1, seconds, words };
        let book = |id, words| BookRow { id, words, ..BookRow::default() };
        // Ten minutes in book 1 at 300 words a minute. Two minutes in book 2 are too few to go by.
        let pace = Pace::of(&[read(1, 600, 3_000), read(2, 120, 200)]);
        assert_eq!(pace.time_to_read(&book(1, 30_000)).as_deref(), Some("1 h 40 min"));
        // 3,200 words in 12 minutes over the library: 266 words a minute.
        assert_eq!(pace.time_to_read(&book(2, 26_600)).as_deref(), Some("1 h 40 min"));
        assert_eq!(pace.time_to_read(&book(3, 0)), None);
        assert_eq!(Pace::of(&[]).time_to_read(&book(3, 15_000)).as_deref(), Some("1 h 0 min"));
        assert_eq!(grouped(-100), "-100");
        assert_eq!(grouped(-1000), "-1,000");
        assert_eq!(grouped(i64::MIN), "-9,223,372,036,854,775,808");
        assert!(!crate::views::time_left(u32::MAX).is_empty());

        // Future reading days stay out of today/week totals, and extreme `today` does not underflow.
        let mut app = App::blank(std::env::temp_dir());
        app.data.reading.push(Read { book: 1, day: 1001, seconds: 500, words: 1000 });
        app.data.reading.push(Read { book: 1, day: 1000, seconds: 120, words: 400 });
        let st = app.stats_view(1000);
        assert_eq!(st.today_seconds, st.days_30[29]);
        assert_eq!(st.week_seconds, st.days_30[23..30].iter().sum::<i64>());
        let _ = app.stats_view(i32::MIN);
    }
}
