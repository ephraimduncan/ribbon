use super::{cover, notice, short_day};
use crate::actions;
use crate::hash::FastMap;
use crate::library::db::{BookId, BookRow, Read, day_of};
use crate::reader::WORDS_A_MINUTE;
use crate::state::{App, Sheet};
use crate::theme::{self, Palette, face, italic, tabular, tracked};
use crate::ui;
use rune::memo::memo;
use rune::{El, GrowthSpec, ScrollSpec, TextStyle, col, el, row, text};
use std::borrow::Cow;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Tally {
    pub seconds: i64,
    pub words: i64,
    pub days: BTreeSet<i32>,
}

pub(super) fn tally<'a>(reading: impl IntoIterator<Item = &'a Read>) -> Tally {
    reading.into_iter().fold(Tally::default(), |mut all, read| {
        all.seconds += read.seconds;
        all.words += read.words;
        all.days.insert(read.day);
        all
    })
}

impl Tally {
    pub fn speed(&self) -> Option<i64> {
        (self.seconds >= 60 && self.words > 0).then(|| self.words * 60 / self.seconds)
    }
}

pub struct Pace {
    books: FastMap<BookId, i64>,
    library: i64,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace { books: FastMap::default(), library: WORDS_A_MINUTE.into() }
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
        let library = if total_seconds >= 60 && total_words > 0 { total_words * 60 / total_seconds } else { WORDS_A_MINUTE.into() };
        let books = by_book
            .into_iter()
            .filter_map(|(book, (seconds, words))| (seconds >= 600 && words > 0).then(|| (book, words * 60 / seconds)))
            .collect();
        Pace { books, library }
    }

    fn speed(&self, book: BookId) -> i64 {
        self.books.get(&book).copied().unwrap_or(self.library).max(1)
    }

    pub fn seconds(&self, book: &BookRow) -> Option<i64> {
        book.words.map(|words| words as i64 * 60 / self.speed(book.id))
    }

    fn seconds_left(&self, book: &BookRow) -> i64 {
        i64::from(book.reading.minutes_left) * i64::from(WORDS_A_MINUTE) * 60 / self.speed(book.id)
    }

    pub fn time_to_read(&self, book: &BookRow) -> Option<String> {
        self.seconds(book).map(span)
    }
}

pub(super) fn span(seconds: i64) -> String {
    match seconds / 60 {
        0 if seconds == 0 => "0 min".into(),
        0 => "under a minute".into(),
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

pub fn hours_from_seconds(seconds: i64) -> String {
    match seconds / 60 {
        minutes if minutes < 60 => format!("{minutes} min"),
        minutes => format!("{} h", minutes / 60),
    }
}

fn date(day: i32, today: i32) -> String {
    let at = chrono::NaiveDate::from_num_days_from_ce_opt;
    at(day).zip(at(today)).map(|(day, today)| short_day(day, today)).unwrap_or_default()
}

pub(super) fn grouped(n: i64) -> String {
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

pub(super) fn dash<T: ToString>(value: Option<T>) -> String {
    value.map_or("—".into(), |value| value.to_string())
}

pub(super) fn figure(name: &str, value: String, p: &Palette) -> El {
    col().w(152.0).gap(2.0)
        .child(text(value).font(tabular(tracked(face(24.0, 400.0, 30.0), -0.01))).color(p.ink))
        .child(text(name).font(italic(12.0, 16.0)).color(p.label))
}

fn brief(seconds: i64) -> String {
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes}"),
    }
}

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

/// The style of the scale and of the dates of a chart.
pub(super) fn small() -> TextStyle {
    tabular(face(11.0, 400.0, 14.0))
}

/// A thin bar for each period: its first day, and the seconds of reading if Ribbon counted them then. `now` is the period of today.
pub(super) fn bars(title: &str, periods: &[(i32, Option<i64>)], now: i32, pointed: Option<i32>, dates: impl Iterator<Item = El>, said: El, p: &Palette) -> El {
    const HEIGHT: f32 = 120.0;
    const GUTTER: f32 = 56.0;
    let most = periods.iter().filter_map(|period| period.1).max().unwrap_or(0);
    let top = [10, 20, 30, 60, 90, 120, 180, 240, 360, 480, 720, 1440, 2400, 4800, 10080].into_iter().map(|minutes| minutes * 60).find(|top| *top >= most).unwrap_or(most);

    let bars = periods.iter().map(|&(day, read)| {
        let bar = match read {
            None => el(),
            Some(0) => el().size(3.0, 3.0).radius(1.5).mb(3.0).fill(p.leader),
            Some(read) => el().w_full().max_w(8.0).h((HEIGHT * read as f32 / top as f32).max(3.0)).corners([2.0, 2.0, 0.0, 0.0]).fill(if day == now { theme::ribbon() } else { p.ink }),
        };
        let apart = pointed.is_some_and(|pointed| pointed != day);
        let bar = col().grow(1.0).min_w(0.0).h(HEIGHT).px(2.0).justify_end().items_center()
            .child(bar.opacity(if apart { 0.28 } else { 1.0 }));
        if read.is_none() {
            return bar;
        }
        bar.on_hover_change(move |s: &mut App, over, _| {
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
        .child(text(brief(top)).font(small()).color(p.label).absolute(10.0, -7.0))
        .child(text(brief(top / 2)).font(small()).color(p.label).absolute(10.0, HEIGHT / 2.0 - 7.0));
    col().gap(12.0)
        .child(row().h(16.0).pr(GUTTER).justify_between().center_y()
            .child(text(title).font(italic(12.0, 16.0)).color(p.label))
            .child(said.font(tabular(face(12.0, 400.0, 16.0)))))
        .child(row().child(plot).child(scale))
        .child(row().pr(GUTTER).children(dates))
}

fn chart_days(seconds: &[i64; 30], today: i32, pointed: Option<i32>, p: &Palette) -> El {
    const DAYS: usize = 30;
    let day_of = |i: usize| today - (DAYS - 1 - i) as i32;
    let dates = (0..DAYS).map(|i| {
        let cell = row().grow(1.0).min_w(0.0).h(14.0);
        match DAYS - 1 - i {
            0 => cell.justify_end().child(text("Today").font(small()).color(p.ink).nowrap()),
            ago if ago % 7 == 0 => cell.justify_center().child(text(day_as(day_of(i), "%-d %b")).font(small()).color(p.label).nowrap()),
            _ => cell,
        }
    });
    let total: i64 = seconds.iter().sum();
    let days_read = seconds.iter().filter(|read| **read > 0).count().max(1) as i64;
    let said = match pointed.and_then(|day| Some((day, *seconds.get(usize::try_from(day - day_of(0)).ok()?)?))) {
        Some((day, read)) => text(format!("{} · {}", day_as(day, "%a %-d %b"), span(read))).color(p.ink),
        None if total == 0 => text("No reading counted yet").color(p.label),
        None => text(format!("{} · {} on a day of reading", span(total), span(total / days_read))).color(p.label),
    };
    let days: Vec<_> = seconds.iter().enumerate().map(|(i, read)| (day_of(i), Some(*read))).collect();
    bars("Last 30 days", &days, today, pointed, dates, said, p)
}

pub(super) fn day_as(day: i32, format: &str) -> String {
    chrono::NaiveDate::from_num_days_from_ce_opt(day).map(|date| date.format(format).to_string()).unwrap_or_default()
}

pub fn page(s: &App, p: &Palette) -> El {
    let today = day_of(s.time());
    let st = s.stats_view(today);
    let total_rows = 1 + st.books.len();
    let list = col()
        .key("stats-rows")
        .role("grid")
        .label("Statistics of each book")
        .focus_group()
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
    let range = ui::segments("stats-range", ["All time", "Year"], usize::from(s.year.is_some()), |s, i| {
        s.year = (i == 1).then(|| super::year::latest(s));
        s.pointed = None;
    });
    let body = match s.year {
        // The scroll area cuts off what is outside it, so it has room for the focus rings.
        Some(year) => col().key("stats-year").px(4.0).mx(-4.0).grow(1.0).min_h(0.0).child(super::year::page(s, year, p)).scroll(ScrollSpec::default()),
        // A window too narrow for the table scrolls it sideways. The figures and the chart keep the width of the page.
        None => super::library::measured(row().key("stats-scroll")).w_full().grow(1.0).min_h(0.0).scroll_x()
            .child(col().key("stats-all").grow(1.0).min_w(TABLE).h_full().child(list).scroll(ScrollSpec::default())),
    };
    super::library::main("stats", 28.0)
        .child(col().gap(12.0)
            .child(row().key("toolbar").h(32.0).justify_between().center_y().window_drag().child(text("Statistics").font(face(15.0, 500.0, 20.0)).color(p.ink)).child(range))
            .children(notice(s)))
        .child(body)
}

const TITLE: f32 = 154.0;
/// The columns after the title, each with its width and its least width in a narrow window.
const COLUMNS: [(&str, f32, f32); 6] = [("Time", 120.0, 90.0), ("Words a minute", 130.0, 100.0), ("Words", 100.0, 72.0), ("Days", 64.0, 40.0), ("Progress", 84.0, 60.0), ("Last read", 84.0, 84.0)];
/// The least width of a row.
const TABLE: f32 = 16.0 + TITLE + 90.0 + 100.0 + 72.0 + 40.0 + 60.0 + 84.0;

fn stats_row(s: &App, i: usize, today: i32) -> El {
    let p = Palette::day();
    let st = s.stats_view(today);
    if i == 0 {
        let width = s.page_width.get();
        let figures = memo("stats-figures", st.rev, || {
            let speed = (st.total_seconds >= 60 && st.total_words > 0).then(|| st.total_words * 60 / st.total_seconds);
            // Four in a line, or less if the window is too narrow.
            row().w_full().max_w(752.0).flex_wrap().gaps(28.0, 48.0)
                .child(figure("Time read", span(st.total_seconds), &p))
                .child(figure("Today", span(st.today_seconds), &p))
                .child(figure("Last 7 days", span(st.week_seconds), &p))
                .child(figure("Days in a row", st.streak.to_string(), &p))
                .child(figure("Words a minute", dash(speed), &p))
                .child(figure("Words read", grouped(st.total_words), &p))
                .child(figure("Days read", st.total_days.to_string(), &p))
                .child(figure("Books finished", st.finished.to_string(), &p))
        });
        let foot = memo("stats-table-head", st.books.is_empty(), || {
            if st.books.is_empty() {
                return text("Ribbon counts the time from one page turn to the next. Read for a while, and the figures of each book show here.").font(face(13.0, 400.0, 19.0)).color(p.label).max_w(520.0).wrap();
            }
            let head = |name: &str| text(name).font(italic(13.0, 16.0)).color(p.label);
            row().h(30.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
                .child(head("Book").grow(1.0).min_w(TITLE))
                .children(COLUMNS.map(|(name, width, least)| head(name).w(width).shrink().min_w(least)))
        });
        let chart = chart_days(&st.days_30, today, s.pointed.filter(|_| s.sheet.is_none()), &p);
        return col().w_full().gap(40.0).child(col().max_w(width).child(figures)).child(chart.max_w(width)).child(foot);
    }
    let Some(stat) = st.books.get(i - 1) else { return el() };
    let book = &s.data.books[stat.book_idx];
    let id = book.id;
    memo(format!("stats-{id}"), st.rev, || {
        let speed = (stat.seconds >= 60 && stat.words > 0).then(|| stat.words * 60 / stat.seconds);
        let values = [span(stat.seconds), dash(speed), grouped(stat.words), stat.days.to_string(), format!("{:.0}%", book.progress * 100.0), stat.last_day.map(|day| date(day, today)).unwrap_or_default()];
        let cells = COLUMNS.into_iter().zip(values).map(|((_, width, least), value)| text(value).font(tabular(face(13.0, 400.0, 16.0))).color(p.label).w(width).shrink().min_w(least));
        ui::focusable(row().key(format!("stats-{id}")).role("row").h(44.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline).hover_fill(p.hover()))
            .focus_ring(2.0, -2.0, p.ink)
            .child(row().grow(1.0).min_w(TITLE).gap(12.0).pr(12.0).center_y()
                .child(cover(s, book, 20.0, 30.0, false))
                .child(text(&book.title).font(face(13.0, 500.0, 16.0)).color(p.ink).shrink().truncate()))
            .children(cells)
            .on_press(move |s: &mut App| s.sheet = Some(Sheet::Stats(id)))
    })
}

pub fn sheet(s: &App, id: BookId) -> El {
    let p = Palette::day();
    let Some(book) = s.book(id) else { return el() };
    let today = day_of(s.time());
    let reading: Vec<&Read> = s.data.reading.iter().filter(|read| read.book == id).collect();
    let read = tally(reading.iter().copied());
    let about = row().gap(16.0)
        .child(cover(s, book, 56.0, 84.0, false))
        .child(col().grow(1.0).min_w(0.0).gap(2.0).pt(2.0)
            .child(text(&book.title).font(tracked(face(20.0, 450.0, 26.0), -0.01)).color(p.ink).w_full().wrap().max_lines(2))
            .child(text(&book.author).font(face(13.0, 400.0, 18.0)).color(p.label))
            .child(text(format!("{:.0}% read", book.progress * 100.0)).font(tabular(face(12.0, 400.0, 18.0))).color(p.label)));
    let left = read.speed().filter(|_| book.reading.minutes_left > 0).map(|_| span(s.index.pace.seconds_left(book)));
    let days = |day: Option<&i32>| dash(day.map(|day| date(*day, today)));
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
    let buttons = if s.reader.is_some() {
        row().justify_end().child(close.default_button())
    } else {
        row().gap(12.0).justify_end().child(close).child(ui::primary("open-book", "Open").default_button().on_press(move |s: &mut App| {
            s.sheet = None;
            actions::open(s, id);
        }))
    };
    ui::sheet("book-stats", 560.0, col().gap(28.0).child(about).child(figures).child(chart(reading, today, s.pointed, &p)), buttons.pt(8.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::db::Reading;
    use chrono::Datelike;

    #[test]
    fn a_book_takes_its_words_at_the_readers_own_pace() {
        let read = |book, seconds, words| Read { book, day: 1, seconds, words };
        let book = |id, words| BookRow { id, words, ..BookRow::default() };
        let pace = Pace::of(&[read(1, 600, 3_000), read(2, 120, 200)]);
        assert_eq!(pace.time_to_read(&book(1, Some(30_000))).as_deref(), Some("1 h 40 min"));
        assert_eq!(pace.time_to_read(&book(2, Some(26_600))).as_deref(), Some("1 h 40 min"));
        assert_eq!(pace.time_to_read(&book(3, None)), None);
        assert_eq!(Pace::of(&[]).time_to_read(&book(3, Some(15_000))).as_deref(), Some("1 h 0 min"));
        let slow = BookRow { id: 2, words: Some(100_000), reading: Reading { minutes_left: 100_000 / WORDS_A_MINUTE - 1, ..Reading::default() }, ..BookRow::default() };
        assert!(pace.seconds_left(&slow) < pace.seconds(&slow).unwrap(), "a part of the book does not take longer than all of it");
        let day = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap().num_days_from_ce();
        assert_eq!([date(day(2026, 12, 12), day(2027, 12, 12)), date(day(2027, 1, 3), day(2027, 12, 12))], ["12 Dec 2026", "3 Jan"]);
        assert_eq!(grouped(-100), "-100");
        assert_eq!(grouped(-1000), "-1,000");
        assert_eq!(grouped(i64::MIN), "-9,223,372,036,854,775,808");
        assert!(!crate::views::time_left(u32::MAX).is_empty());

        let mut app = App::blank(std::env::temp_dir());
        app.data.reading.push(Read { book: 1, day: 1001, seconds: 500, words: 1000 });
        app.data.reading.push(Read { book: 1, day: 1000, seconds: 120, words: 400 });
        let st = app.stats_view(1000);
        assert_eq!(st.today_seconds, st.days_30[29]);
        assert_eq!(st.week_seconds, st.days_30[23..30].iter().sum::<i64>());
        let _ = app.stats_view(i32::MIN);
    }
}
