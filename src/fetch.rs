use crate::book::Meta;
use crate::book::html::{self, Token};
use crate::hash::FastMap;
use crate::library::db::{BookId, BookRow, Db};
use crate::library::search::fold;
use crate::library::{par_map, thumbnail};
use crate::state::{App, Cover};
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_COVER, RADIUS_SHEET, face, italic, tabular};
use crate::ui;
use crate::views;
use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use rune::{El, Key, KeyEvent, ScrollSpec, Waker, col, el, row, text};
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

pub const APPLE_BOOKS: &str = "Apple Books";
pub const GOODREADS: &str = "Goodreads";
pub const OPEN_LIBRARY: &str = "Open Library";
pub const LIBGEN: &str = "Library Genesis";
/// The room beside the scrolled part of the dialog for the rings around its first cover.
const RINGS: f32 = 6.0;
/// Library Genesis mirrors come and go.
const LIBGEN_SITE: &str = "https://libgen.li";
pub const AGENT: &str = concat!("Ribbon/", env!("CARGO_PKG_VERSION"), " (ebook reader)");
const SOURCES: [(&str, Ask); 4] = [(APPLE_BOOKS, ask_apple_books), (GOODREADS, ask_goodreads), (OPEN_LIBRARY, ask_open_library), (LIBGEN, ask_libgen)];
/// Each source searches for this many books at a time. More would run out of open files.
const SEARCHES: usize = 4;
static WEB: LazyLock<ureq::Agent> = LazyLock::new(|| ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).build().into());

#[derive(Clone, Debug, Default)]
pub struct Match {
    pub source: &'static str,
    pub title: String,
    pub author: String,
    pub translator: String,
    pub published: String,
    pub tags: Vec<String>,
    pub series: String,
    pub series_index: f64,
    pub description: String,
    pub cover: Option<Vec<u8>>,
    /// The decoded cover, which only the shown book and the next one have.
    pub picture: Option<Cover>,
}

type Ask = fn(&str, &str) -> Result<Vec<Match>, String>;
type Answer = (i64, &'static str, Result<Vec<Match>, String>);
/// The books that a source has not started to search for: the id, the title and the author.
type Queue = Arc<Mutex<VecDeque<(i64, String, String)>>>;

pub const FIELDS: [&str; 7] = ["Title", "Author", "Translator", "Published", "Tags", "Series", "Description"];

pub struct Job {
    pub book: BookRow,
    pub pick: usize,
    pub take: [bool; 7],
    pub take_cover: bool,
    matches: Vec<Match>,
    /// How many sources did not answer yet.
    waiting: usize,
    /// The dialog showed a match of this book.
    seen: bool,
    failures: Vec<String>,
}

pub struct Fetch {
    pub jobs: Vec<Job>,
    pub at: usize,
    /// The library did not save the last choice, and `App.notice` says why.
    failed: bool,
    answers: Receiver<Answer>,
    queues: Vec<Queue>,
}

impl Match {
    fn field(&self, i: usize) -> String {
        match i {
            0 => self.title.clone(),
            1 => self.author.clone(),
            2 => self.translator.clone(),
            3 => self.published.clone(),
            4 => self.tags.join(", "),
            5 => numbered(&self.series, self.series_index),
            _ => self.description.clone(),
        }
    }
}

fn numbered(series: &str, number: f64) -> String {
    if !series.is_empty() && number > 0.0 { format!("{series}, {number}") } else { series.to_string() }
}

fn held(book: &BookRow, i: usize) -> String {
    match i {
        0 => book.title.clone(),
        1 => book.author.clone(),
        2 => book.translator.clone(),
        3 => book.published.clone(),
        4 => book.tags.join(", "),
        5 => numbered(&book.series, book.series_index),
        _ => book.description.clone(),
    }
}

impl Job {
    pub fn new(book: BookRow) -> Job {
        Job { book, pick: 0, take: [true; 7], take_cover: true, matches: Vec::new(), waiting: SOURCES.len(), seen: false, failures: Vec::new() }
    }

    #[cfg(any(debug_assertions, test))]
    pub fn found(&mut self, matches: Vec<Match>) {
        self.matches = matches;
        self.waiting = 0;
    }

    /// Keeps the matches in the order of `SOURCES`, but puts them last if the user saw one, so that its place stays.
    fn hear(&mut self, source: &str, answer: Result<Vec<Match>, String>) {
        self.waiting -= 1;
        match answer {
            Ok(matches) => {
                let rank = |name: &str| SOURCES.iter().position(|(source, _)| *source == name);
                let at = if self.seen { self.matches.len() } else { self.matches.partition_point(|m| rank(m.source) < rank(source)) };
                self.matches.splice(at..at, matches);
            }
            Err(e) => self.failures.push(format!("{source} ({e})")),
        }
    }

    fn searching(&self) -> bool {
        self.matches.is_empty() && self.waiting > 0
    }

    fn shown(&self) -> Option<&Match> {
        self.matches.get(self.pick)
    }

    fn cover(&self) -> Option<&[u8]> {
        self.shown()?.cover.as_deref().filter(|_| self.take_cover)
    }

    fn merged(&self) -> Option<Meta> {
        let found = self.shown()?;
        let pick = |i: usize| if self.take[i] && !found.field(i).is_empty() { found.field(i) } else { held(&self.book, i) };
        let tags = if self.take[4] && !found.tags.is_empty() { found.tags.clone() } else { self.book.tags.clone() };
        let same = found.series.to_lowercase() == self.book.series.to_lowercase();
        let (series, series_index) = match found.series_index {
            _ if !self.take[5] || found.series.is_empty() => (&self.book.series, self.book.series_index),
            0.0 if same => (&found.series, self.book.series_index),
            number => (&found.series, number),
        };
        Some(Meta {
            title: pick(0),
            author: pick(1),
            translator: pick(2),
            published: pick(3),
            tags,
            series: series.clone(),
            series_index,
            description: pick(6),
            language: String::new(),
        })
    }
}

impl Fetch {
    pub fn start(books: Vec<BookRow>, waker: Option<Waker>, demo: bool) -> Fetch {
        let (answers, queues) = search_all(if demo { &[] } else { &books }, waker, SOURCES);
        Fetch { jobs: books.into_iter().map(Job::new).collect(), at: 0, failed: false, answers, queues }
    }

    /// Takes the books that left the dialog out of the queues.
    fn trim_queues(&self) {
        for queue in &self.queues {
            if let Ok(mut waiting) = queue.lock() {
                waiting.retain(|(id, ..)| self.jobs.iter().any(|job| job.book.id == *id));
            }
        }
    }

    fn mark_seen(&mut self) {
        if let Some(job) = self.jobs.get_mut(self.at) {
            job.seen |= !job.matches.is_empty();
        }
    }

    /// Decodes the covers of the shown book and of the next one, which Skip shows, and drops the pixels of the others.
    /// A cover that is not a picture counts as none. True if there was one.
    fn decode_covers(&mut self, waker: Option<&Waker>) -> bool {
        let mut failed = false;
        for (i, job) in self.jobs.iter_mut().enumerate() {
            for found in &mut job.matches {
                if i != self.at && i != self.at + 1 {
                    found.picture = None;
                    continue;
                }
                if found.picture.is_none() {
                    found.picture = found.cover.clone().map(|bytes| decode(bytes, waker.cloned()));
                }
                if found.picture.as_ref().is_some_and(|picture| picture.failed.load(Ordering::Relaxed)) {
                    (found.cover, found.picture) = (None, None);
                    failed = true;
                }
            }
        }
        failed
    }
}

/// Decodes on a thread, or at once if there is no waker, as in a snapshot.
fn decode(bytes: Vec<u8>, waker: Option<Waker>) -> Cover {
    let cover = Cover::default();
    let (target, on_thread) = (cover.clone(), waker.is_some());
    let fill = move || {
        if target.decode(&bytes).is_none() {
            target.failed.store(true, Ordering::Relaxed);
            if let Some(wake) = waker {
                wake();
            }
        }
    };
    if on_thread {
        std::thread::spawn(fill);
    } else {
        fill();
    }
    cover
}

fn search_all(books: &[BookRow], waker: Option<Waker>, sources: [(&'static str, Ask); 4]) -> (Receiver<Answer>, Vec<Queue>) {
    let (send, answers) = channel();
    let mut queues = Vec::new();
    let waiting: VecDeque<_> = books.iter().map(|book| (book.id, book.title.clone(), book.author.clone())).collect();
    for (source, ask) in sources {
        let waiting = Arc::new(Mutex::new(waiting.clone()));
        queues.push(waiting.clone());
        for _ in 0..SEARCHES.min(books.len()) {
            let (send, waker, waiting) = (send.clone(), waker.clone(), waiting.clone());
            std::thread::spawn(move || {
                while let Some((id, title, author)) = waiting.lock().ok().and_then(|mut books| books.pop_front()) {
                    let answer = std::panic::catch_unwind(|| ask(&title, &author)).unwrap_or_else(|_| Err("the search stopped".into()));
                    if send.send((id, source, answer)).is_err() {
                        return;
                    }
                    if let Some(wake) = &waker {
                        wake();
                    }
                }
            });
        }
    }
    (answers, queues)
}

pub fn poll(s: &mut App) -> bool {
    let Some(fetch) = &mut s.fetch else { return false };
    fetch.mark_seen();
    let mut changed = false;
    while let Ok((id, source, answer)) = fetch.answers.try_recv() {
        if let Some(job) = fetch.jobs.iter_mut().find(|j| j.book.id == id) {
            job.hear(source, answer);
            changed = true;
        }
    }
    changed | fetch.decode_covers(s.waker.as_ref())
}

pub fn on_key(s: &mut App, event: &KeyEvent) -> bool {
    match event.key {
        Key::Escape => leave(s),
        Key::Right => step_match(s, 1),
        Key::Left => step_match(s, -1),
        _ => return false,
    }
    true
}

fn leave(s: &mut App) {
    s.fetch = None;
    s.refresh();
}

fn step_match(s: &mut App, by: isize) {
    if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
        let count = job.matches.len().max(1) as isize;
        job.pick = (job.pick as isize + by).rem_euclid(count) as usize;
    }
}

fn write(db: &Db, job: &Job, covers: &FastMap<BookId, Vec<u8>>) -> rusqlite::Result<()> {
    let Some(meta) = job.merged() else { return Ok(()) };
    db.set_meta(job.book.id, &meta)?;
    if let Some(cover) = covers.get(&job.book.id) {
        db.set_cover(job.book.id, cover)?;
    }
    Ok(())
}

fn next(s: &mut App) {
    let mut removed = None;
    let mut empty = false;
    if let Some(fetch) = &mut s.fetch {
        if fetch.at < fetch.jobs.len() {
            removed = Some(fetch.jobs.remove(fetch.at).book.id);
        }
        fetch.at = fetch.at.min(fetch.jobs.len().saturating_sub(1));
        fetch.trim_queues();
        empty = fetch.jobs.is_empty();
    }
    if let Some(id) = removed {
        s.drop_cover(id);
    }
    if empty {
        leave(s);
    }
}

fn apply(s: &mut App, all: bool) {
    let Some(fetch) = &mut s.fetch else { return };
    let chosen: Vec<&Job> = if all { fetch.jobs.iter().collect() } else { fetch.jobs.get(fetch.at).into_iter().collect() };
    let result = if let Some(lib) = &s.lib {
        let covers = par_map(&chosen, |job| Some((job.book.id, thumbnail(job.cover()?)?))).into_iter().collect();
        lib.db.transaction(|db| chosen.iter().try_for_each(|job| write(db, job, &covers))).map_err(|e| e.to_string())
    } else {
        Ok(())
    };
    let failed_before = std::mem::replace(&mut fetch.failed, result.is_err());
    if let Err(e) = result {
        s.notice = Some(format!("Ribbon could not save the metadata: {e}. Try again."));
        return;
    }
    if failed_before {
        s.notice = None;
    }
    if !all {
        return next(s);
    }
    let (searching, done) = std::mem::take(&mut fetch.jobs).into_iter().partition::<Vec<_>, _>(Job::searching);
    (fetch.jobs, fetch.at) = (searching, 0);
    fetch.trim_queues();
    if fetch.jobs.is_empty() {
        s.fetch = None;
    }
    for job in done {
        s.drop_cover(job.book.id);
    }
    s.refresh();
}

pub fn view(s: &App) -> Option<El> {
    let p = Palette::day();
    let fetch = s.fetch.as_ref()?;
    let job = fetch.jobs.get(fetch.at)?;
    let sources = format!("{}. {APPLE_BOOKS}, {GOODREADS}, {OPEN_LIBRARY} and {LIBGEN}.", views::plural(fetch.jobs.len(), "book", "books"));
    let heading = col().gap(4.0)
        .child(text("Fetch metadata").font(face(15.0, 500.0, 20.0)).color(p.ink))
        .child(text(sources).font(face(13.0, 400.0, 18.0)).color(p.label).w_full().wrap());
    let card = if fetch.jobs.len() == 1 {
        col().w(740.0).max_h(720.0).child(heading.px(40.0).pt(28.0)).child(detail(s, fetch, job, &p))
    } else {
        let list = col().children(fetch.jobs.iter().enumerate().map(|(i, job)| {
            let state = match job.matches.len() {
                0 if job.searching() => "searching…".to_string(),
                0 if !job.failures.is_empty() => "no answer".to_string(),
                0 => "no match".to_string(),
                count => views::plural(count, "match", "matches"),
            };
            ui::nav_row(format!("job-{}", job.book.id), &job.book.title, state, i == fetch.at, &p).on_press(move |s: &mut App| {
                if let Some(fetch) = &mut s.fetch {
                    fetch.mark_seen();
                    fetch.at = i;
                }
            })
        }));
        let side = col().key("jobs").w(300.0).h_full().px(12.0).pt(28.0).pb(24.0).gap(20.0).fill(p.plinth)
            .child(heading.px(8.0))
            .child(list.scroll(ScrollSpec::default()).grow(1.0).min_h(0.0));
        row().w_full().max_w(1040.0).h(720.0).child(side).child(detail(s, fetch, job, &p).grow(1.0).min_w(0.0).h_full())
    };
    Some(ui::dialog(card.key("fetch").shrink().min_h(0.0).radius(RADIUS_SHEET).fill(p.wall).clip_rounded(RADIUS_SHEET), leave))
}

fn detail(s: &App, fetch: &Fetch, job: &Job, p: &Palette) -> El {
    let found = job.shown();
    let many = fetch.jobs.len() > 1;
    let mut found_here = col().gap(28.0);
    if let Some(found) = found {
        found_here = found_here.child(covers(s, job, found, p)).child(fields(job, found, p));
    } else {
        let words = if job.searching() {
            "Searching…".to_string()
        } else if job.failures.is_empty() {
            "Nothing found for this book. Edit its title or author and try again.".to_string()
        } else {
            format!("Nothing found. No answer came from {}. Try again later, or edit the title or author of the book.", job.failures.join(", "))
        };
        found_here = found_here.child(text(words).font(face(13.0, 400.0, 19.0)).color(p.label).w_full().wrap());
    }
    let found_here = found_here.mx(-RINGS).px(RINGS).scroll(ScrollSpec::default()).shrink().min_h(0.0);
    let found_here = if many { found_here.grow(1.0) } else { found_here };
    let count = job.matches.len();
    let more = if job.waiting > 0 { ", searching…" } else { "" };
    let place = if count > 0 { format!("Match {} of {count}{more}", job.pick + 1) } else { String::new() };
    let mut counter = row().key("match-count").h(32.0).center_y().child(text(place).font(tabular(face(13.0, 400.0, 16.0))).color(p.label));
    if count > 1 {
        counter = counter.role("button").label("Next match").radius(RADIUS_CONTROL).focusable(true).focus_ring(2.0, 2.0, p.ink).on_press(|s: &mut App| step_match(s, 1));
    }
    let mut buttons = row().gap(12.0).child(ui::button("skip", "Skip", s).on_press(next));
    if found.is_some() {
        buttons = buttons.child(ui::button("apply", "Apply to this book", s).on_press(|s: &mut App| apply(s, false)));
    }
    if many && fetch.jobs.iter().any(|j| !j.matches.is_empty()) {
        buttons = buttons.child(ui::primary("apply-all", format!("Apply to all {}", fetch.jobs.len())).on_press(|s: &mut App| apply(s, true)));
    }
    col().key("match").min_h(0.0).px(40.0).pt(28.0).pb(24.0).gap(28.0)
        .child(found_here)
        .children(s.notice.as_ref().filter(|_| fetch.failed).map(|notice| text(notice).key("fetch-notice").font(face(12.0, 400.0, 16.0)).color(theme::ribbon()).w_full().wrap()))
        .child(row().h(32.0).center_y().justify_between().child(counter).child(buttons))
}

fn covers(s: &App, job: &Job, found: &Match, p: &Palette) -> El {
    let chosen = |on: bool, frame: El| if on { frame.box_shadow(theme::ring(2.0, p.wall)).box_shadow(theme::ring(4.0, p.ink)) } else { frame };
    let picture = found.picture.as_ref();
    let tile = |key: &'static str, picture: El, caption: &str, on: bool| {
        col().key(key).role("radio").checked(on).w(96.0).gap(10.0)
            .child(chosen(on, el().size(96.0, 144.0).radius(RADIUS_COVER).child(picture)))
            .child(text(caption).font(face(12.0, 400.0, 16.0)).color(if on { p.ink } else { p.label }))
    };
    let choice = |tile: El, take: bool| {
        tile.focusable(true).focus_ring(2.0, 4.0, p.ink).focus_ring_radius(RADIUS_CONTROL).on_press(move |s: &mut App| {
            if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
                job.take_cover = take;
            }
        })
    };
    let has = job.book.has_cover;
    let mine = views::cover(s, &job.book, 96.0, 144.0, false);
    let mine = tile("cover-kept", mine, if has { "In your library" } else { "None in the file" }, !job.take_cover || picture.is_none());
    let mut choices = row().gap(24.0);
    if let Some(cover) = picture {
        let picture = el().size(96.0, 144.0).pixels_fit(&cover.pixels, rune::SurfaceFit::Fill).clip_rounded(RADIUS_COVER);
        choices = choices.child(choice(tile("cover-found", picture, found.source, job.take_cover), true)).child(choice(mine, false));
    } else {
        choices = choices.child(mine);
    }
    col().gap(12.0).child(text("Cover").font(italic(12.0, 16.0)).color(p.label)).child(choices)
}

fn fields(job: &Job, found: &Match, p: &Palette) -> El {
    let head = row().h(26.0).gap(16.0).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(el().w(14.0))
        .child(el().w(88.0))
        .child(text("In your library").font(italic(12.0, 16.0)).color(p.label).w(150.0))
        .child(text("Found").font(italic(12.0, 16.0)).color(p.label).grow(1.0));
    let dash = |value: String| if value.is_empty() { "—".to_string() } else { value };
    let rows = FIELDS.iter().enumerate().map(|(i, name)| {
        let value = found.field(i);
        let empty = value.is_empty();
        let on = job.take[i] && !empty;
        let long = *name == "Description";
        let found_cell = if empty {
            text("Nothing found").font(face(13.0, 400.0, 16.0)).color(p.label)
        } else {
            text(value).font(face(13.0, 400.0, if long { 19.0 } else { 16.0 })).color(p.ink).wrap().max_lines(if long { 6 } else { 2 })
        };
        let mut line = row().key(format!("field-{name}")).min_h(38.0).gap(16.0).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
            .child(ui::checkbox(on))
            .child(text(*name).font(italic(12.0, 16.0)).color(p.label).w(88.0))
            .child(text(dash(held(&job.book, i))).font(face(13.0, 400.0, 16.0)).color(p.label).w(150.0).truncate())
            .child(found_cell.grow(1.0).min_w(0.0));
        if !empty {
            line = line.role("checkbox").checked(on).focusable(true).focus_ring(2.0, 2.0, p.ink).focus_ring_radius(RADIUS_CONTROL).on_press(move |s: &mut App| {
                if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
                    job.take[i] = !job.take[i];
                }
            });
        }
        if long { line.items_start().py(10.0) } else { line.center_y() }
    });
    col().key("fields").child(head).children(rows)
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    let mut answer = WEB.get(url).header("User-Agent", AGENT).call().map_err(|e| e.to_string())?;
    answer.body_mut().read_to_vec().map_err(|e| e.to_string())
}

fn json(url: &str) -> Result<Value, String> {
    get(url).and_then(|body| serde_json::from_slice(&body).map_err(|e| e.to_string()))
}

fn ask_apple_books(title: &str, author: &str) -> Result<Vec<Match>, String> {
    let words = query(&format!("{title} {author}"));
    let found = json(&format!("https://itunes.apple.com/search?media=ebook&limit=8&term={words}"))?;
    Ok(nearest(title, author, apple_books(&found)).into_iter().map(|(mut m, cover)| {
        m.cover = cover.and_then(|url| get(&url).ok());
        m
    }).collect())
}

fn ask_goodreads(title: &str, author: &str) -> Result<Vec<Match>, String> {
    let words = query(&format!("{title} {author}"));
    let found = json(&format!("https://www.goodreads.com/book/auto_complete?format=json&q={words}"))?;
    Ok(nearest(title, author, goodreads(&found)).into_iter().map(|(mut m, (page, cover))| {
        // The search answer cuts the description short. The page of the book has all of it.
        let page = get(&format!("https://www.goodreads.com{page}")).map(|body| String::from_utf8_lossy(&body).into_owned()).unwrap_or_default();
        (m.description, m.published) = goodreads_page(&page);
        m.cover = cover.and_then(|url| get(&url).ok());
        m
    }).collect())
}

fn ask_open_library(title: &str, author: &str) -> Result<Vec<Match>, String> {
    let words = query(&format!("{title} {author}"));
    let found = json(&format!("https://openlibrary.org/search.json?q={words}&lang=en&limit=5&fields=key,title,author_name,first_publish_year,subject,cover_i,editions,editions.title"))?;
    Ok(nearest(title, author, open_library(&found, title)).into_iter().map(|(mut m, (work, cover))| {
        m.description = json(&format!("https://openlibrary.org{work}.json")).map(|w| description(&w)).unwrap_or_default();
        m.cover = cover.and_then(|id| get(&format!("https://covers.openlibrary.org/b/id/{id}-L.jpg")).ok());
        m
    }).collect())
}

fn ask_libgen(title: &str, author: &str) -> Result<Vec<Match>, String> {
    let words = query(&format!("{title} {author}"));
    let url = format!("{LIBGEN_SITE}/index.php?req={words}&columns%5B%5D=t&columns%5B%5D=a&objects%5B%5D=f&topics%5B%5D=l&topics%5B%5D=f&filesuns=all");
    let mut answer = WEB.get(&url).header("User-Agent", AGENT).header("Cookie", "covers=on").call().map_err(|e| e.to_string())?;
    let page = answer.body_mut().read_to_string().map_err(|e| e.to_string())?;
    Ok(nearest(title, author, libgen(&page)).into_iter().map(|(mut m, cover)| {
        // The site gives a cover only to a request that comes from one of its own pages.
        m.cover = cover.and_then(|path| {
            let mut answer = WEB.get(&format!("{LIBGEN_SITE}{path}")).header("User-Agent", AGENT).header("Referer", &format!("{LIBGEN_SITE}/")).call().ok()?;
            answer.body_mut().read_to_vec().ok().filter(|picture| !picture.is_empty())
        });
        m
    }).collect())
}

fn nearest<T>(title: &str, author: &str, found: Vec<(Match, T)>) -> Vec<(Match, T)> {
    let (asked, by) = (word_set(title), word_set(author));
    let mut near: Vec<(usize, (Match, T))> = found.into_iter().filter_map(|(m, rest)| {
        let (got, written) = (word_set(&m.title), word_set(&m.author));
        let authors = by.is_empty() || written.is_empty() || !by.is_disjoint(&written);
        (agree(&asked, &got) && authors).then(|| (asked.symmetric_difference(&got).count(), (m, rest)))
    }).collect();
    near.sort_by_key(|(apart, _)| *apart);
    near.into_iter().take(2).map(|(_, found)| found).collect()
}

fn agree(asked: &BTreeSet<String>, got: &BTreeSet<String>) -> bool {
    !got.is_empty() && (asked.is_subset(got) || got.is_subset(asked))
}

fn word_set(text: &str) -> BTreeSet<String> {
    words(&fold(text)).map(String::from).collect()
}

/// Thai and Hindi words have marks that are not letters, and Sinhala words also have joiners.
fn words(text: &str) -> impl Iterator<Item = &str> {
    let kinds = CodePointMapData::<GeneralCategory>::new();
    let inside = move |c: char| c.is_alphanumeric() || c == '\u{200d}' || GeneralCategoryGroup::Mark.contains(kinds.get(c));
    text.split(move |c| !inside(c)).filter(|word| word.contains(char::is_alphanumeric))
}

pub(crate) fn query(text: &str) -> String {
    let text = ComposingNormalizerBorrowed::new_nfc().normalize(text);
    let escape = |word: &str| word.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    words(&text).map(escape).collect::<Vec<_>>().join("+")
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

fn plain(words: &str) -> String {
    html::blocks(words).blocks.iter().map(|b| b.text.replace('\n', " ")).collect::<Vec<_>>().join(" ")
}

fn apple_books(found: &Value) -> Vec<(Match, Option<String>)> {
    found["results"].as_array().into_iter().flatten().map(|book| {
        let mut tags = strings(&book["genres"]);
        tags.retain(|genre| genre != "Books");
        let m = Match {
            source: APPLE_BOOKS,
            title: book["trackName"].as_str().unwrap_or_default().to_string(),
            author: book["artistName"].as_str().unwrap_or_default().to_string(),
            published: book["releaseDate"].as_str().unwrap_or_default().chars().take(4).collect(),
            tags,
            description: plain(book["description"].as_str().unwrap_or_default()),
            ..Match::default()
        };
        // The answer names a thumbnail. The same address with a larger size gives the full cover.
        (m, book["artworkUrl100"].as_str().map(|url| url.replace("100x100bb", "600x900bb")))
    }).collect()
}

fn goodreads(found: &Value) -> Vec<(Match, (String, Option<String>))> {
    found.as_array().into_iter().flatten().map(|book| {
        let (full, bare) = (book["title"].as_str().unwrap_or_default(), book["bookTitleBare"].as_str().unwrap_or_default());
        // "Barchester Towers (Chronicles of Barsetshire, #2)": the series follows the bare title.
        let series = full.strip_prefix(bare).and_then(|rest| rest.trim().strip_prefix('(')?.strip_suffix(')')).unwrap_or_default();
        let (series, number) = series.split_once(", #").unwrap_or((series, ""));
        // A book in two series has "(One, #2; Two, #5)".
        let number = number.split(';').next().and_then(|n| n.trim().parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0);
        let m = Match {
            source: GOODREADS,
            title: bare.to_string(),
            author: book["author"]["name"].as_str().unwrap_or_default().to_string(),
            series: series.to_string(),
            series_index: number.unwrap_or_default(),
            ..Match::default()
        };
        // The address names a thumbnail's size between "._" and "_.". Without it the cover is whole.
        let cover = book["imageUrl"].as_str().filter(|url| !url.contains("/nophoto/")).map(|url| match url.rsplit_once("._").and_then(|(head, tail)| Some((head, tail.rsplit_once("_.")?.1))) {
            Some((head, extension)) => format!("{head}.{extension}"),
            None => url.to_string(),
        });
        (m, (book["bookUrl"].as_str().unwrap_or_default().to_string(), cover))
    }).collect()
}

fn goodreads_page(page: &str) -> (String, String) {
    // The page describes its author too. The description of the book follows the full title.
    let book = page.split_once("\"titleComplete\":").map_or("", |(_, after)| after);
    let description = book.split_once("\"description\":").and_then(|(_, after)| serde_json::Deserializer::from_str(after).into_iter::<String>().next()?.ok());
    let millis = page.split_once("\"publicationTime\":").and_then(|(_, after)| after.split(|c: char| !c.is_ascii_digit() && c != '-').next()?.parse::<i64>().ok());
    let year = millis.and_then(chrono::DateTime::from_timestamp_millis).map(|time| time.format("%Y").to_string());
    (plain(&description.unwrap_or_default()), year.unwrap_or_default())
}

/// A row of the list has a cell for the cover when the site shows covers, then the title, the
/// authors, the publisher, the year and the language, and then cells about the file.
fn libgen(page: &str) -> Vec<(Match, Option<String>)> {
    let mut out = Vec::new();
    let (mut cells, mut cover): (Vec<String>, Option<String>) = (Vec::new(), None);
    // Inside `<i>` and `<span>` are numbers and badges, which are not part of what a cell says.
    let (mut in_cell, mut aside) = (false, 0u32);
    for token in html::tokens(page) {
        match token {
            Token::Tag(tag) => match (tag.name.as_ref(), tag.close) {
                ("tr", false) => (cells, cover) = (Vec::new(), None),
                ("td", false) => {
                    cells.push(String::new());
                    (in_cell, aside) = (true, 0);
                }
                ("td", true) => in_cell = false,
                ("img", false) if cells.len() == 1 => cover = tag.attr("src").filter(|src| src.contains("/covers/")).map(|src| src.replace("_small", "")),
                ("i" | "span", false) if !tag.empty => aside += 1,
                ("i" | "span", true) => aside = aside.saturating_sub(1),
                ("tr", true) => {
                    let Some(first @ (0 | 1)) = cells.len().checked_sub(9) else { continue };
                    let cell = |i: usize| html::squash(&cells[first + i]);
                    // "Melville, Herman; Parker, Hershel" is two authors, each with the family name first.
                    let authors = cell(1).split(';').map(|name| match name.split_once(',') {
                        Some((family, given)) => format!("{} {}", given.trim(), family.trim()),
                        None => name.trim().to_string(),
                    }).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ");
                    let m = Match { source: LIBGEN, title: cell(0), author: authors, published: cell(3).chars().filter(char::is_ascii_digit).take(4).collect(), ..Match::default() };
                    out.push((m, cover.take()));
                }
                _ => {}
            },
            Token::Text(text) | Token::Literal(text) if in_cell && aside == 0 => {
                if let Some(cell) = cells.last_mut() {
                    cell.push_str(&html::decoded(text));
                }
            }
            Token::Text(_) | Token::Literal(_) => {}
        }
    }
    out
}

fn open_library(found: &Value, asked: &str) -> Vec<(Match, (String, Option<u64>))> {
    let asked = word_set(asked);
    found["docs"].as_array().into_iter().flatten().map(|doc| {
        let mut tags = strings(&doc["subject"]);
        // Open Library lists dozens of subjects; the short plain ones read as tags.
        tags.retain(|t| t.len() <= 24 && !t.contains(':') && !t.contains('/') && !t.contains('_'));
        tags.truncate(4);
        // A work has its first title. The edition can have the title of the book, or one in some other language.
        let edition = doc["editions"]["docs"][0]["title"].as_str().filter(|title| agree(&asked, &word_set(title)));
        let m = Match {
            source: OPEN_LIBRARY,
            title: edition.or(doc["title"].as_str()).unwrap_or_default().to_string(),
            author: strings(&doc["author_name"]).join(", "),
            published: doc["first_publish_year"].as_u64().map(|y| y.to_string()).unwrap_or_default(),
            tags,
            ..Match::default()
        };
        (m, (doc["key"].as_str().unwrap_or_default().to_string(), doc["cover_i"].as_u64()))
    }).collect()
}

/// A work's description, which Open Library gives as a string or as an object holding one.
fn description(work: &Value) -> String {
    let words = work["description"].as_str().or_else(|| work["description"]["value"].as_str()).unwrap_or_default();
    html::squash(&words.split("----------").next().unwrap_or_default().replace(['*', '_'], ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_open_library_answer() {
        let answer: Value = serde_json::from_str(r#"{"docs":[{"author_name":["Leo Tolstoy"],"cover_i":2560652,"first_publish_year":1876,"key":"/works/OL267096W","title":"Анна Каренина","editions":{"docs":[{"title":"Anna Karenina"}]},"subject":["Fiction","Adultery","nyt:paperback=2010","FICTION / Classics","Russia","Love stories","Drama"]}]}"#).unwrap();
        let (m, (work, cover)) = open_library(&answer, "Anna Karenina").remove(0);
        assert_eq!((m.title.as_str(), m.author.as_str(), m.published.as_str()), ("Anna Karenina", "Leo Tolstoy", "1876"));
        assert_eq!(m.tags, ["Fiction", "Adultery", "Russia", "Love stories"]);
        assert_eq!((work.as_str(), cover), ("/works/OL267096W", Some(2560652)));
        assert_eq!(open_library(&answer, "Анна Каренина")[0].0.title, "Анна Каренина");
        assert_eq!(description(&serde_json::json!({"description": {"type": "/type/text", "value": "*A married* woman.\n----------\nSee also"}})), "A married woman.");
        assert_eq!(description(&serde_json::json!({"description": "Plain."})), "Plain.");
    }

    #[test]
    fn reads_an_apple_books_answer() {
        let answer = serde_json::json!({"results": [{"trackName": "Frugality", "artistName": "Dag Heward-Mills", "releaseDate": "2026-04-15T07:00:00Z", "genres": ["Christianity", "Books"], "description": "The <b>old</b> principle.<br />It works.", "artworkUrl100": "https://x.test/a.jpg/100x100bb.jpg"}]});
        let (m, cover) = apple_books(&answer).remove(0);
        assert_eq!((m.title.as_str(), m.author.as_str(), m.published.as_str(), m.description.as_str()), ("Frugality", "Dag Heward-Mills", "2026", "The old principle. It works."));
        assert_eq!(m.tags, ["Christianity"]);
        assert_eq!(cover.as_deref(), Some("https://x.test/a.jpg/600x900bb.jpg"));
        assert!(apple_books(&serde_json::json!({"errorMessage": "no"})).is_empty());
    }

    #[test]
    fn reads_a_goodreads_answer_and_page() {
        let answer = serde_json::json!([
            {"title": "Barchester Towers (Chronicles of Barsetshire, #2)", "bookTitleBare": "Barchester Towers", "author": {"name": "Anthony Trollope"}, "bookUrl": "/book/show/125321", "imageUrl": "https://i.test/books/1l/125321._SY75_.jpg"},
            {"title": "Frugality", "bookTitleBare": "Frugality", "author": {"name": "Dag Heward-Mills"}, "bookUrl": "/book/show/33891784", "imageUrl": "https://i.test/nophoto/book/111x148._SX50_.png"},
        ]);
        let found = goodreads(&answer);
        assert_eq!((found[0].0.title.as_str(), found[0].0.series.as_str(), found[0].0.series_index), ("Barchester Towers", "Chronicles of Barsetshire", 2.0));
        for (series, name, number) in [("One, #1.5", "One", 1.5), ("One, #1-3", "One", 0.0), ("One", "One", 0.0), ("One, #2; Two, #5", "One", 2.0), ("One, #inf", "One", 0.0), ("One, #-1", "One", 0.0)] {
            let answer = serde_json::json!([{"title": format!("A ({series})"), "bookTitleBare": "A"}]);
            let (m, _) = goodreads(&answer).remove(0);
            assert_eq!((m.series.as_str(), m.series_index), (name, number), "{series}");
        }
        assert_eq!(found[0].1, ("/book/show/125321".to_string(), Some("https://i.test/books/1l/125321.jpg".to_string())));
        assert_eq!((found[1].0.series.as_str(), &found[1].1.1), ("", &None));
        let page = r#"{"Contributor:1":{"name":"A","description":"The author."},"Book:2":{"title":"Frugality","titleComplete":"Frugality","description":"An \"old\" principle.\u003cbr /\u003eIt works.","details":{"publicationTime":852105600000}}}"#;
        assert_eq!(goodreads_page(page), ("An \"old\" principle. It works.".to_string(), "1997".to_string()));
        assert_eq!(goodreads_page("<html>Sign in</html>"), (String::new(), String::new()));
    }

    #[test]
    fn reads_a_library_genesis_page() {
        let page = r#"<table id="tablelibgen"><thead><tr><th>Title</th></tr></thead><tbody>
            <tr><td><a href="edition.php?id=1"><img src="/covers/4502000/ceea_small.jpg"></a></td>
            <td><a title="x" href="edition.php?id=1">Frugality <i></i></a><br><a href="edition.php?id=1"><i><font color="green"> 9789988779719</font></a></i> <nobr><span class="badge">b</span> <span class="badge badge-secondary"">l 4502233</span></nobr></td>
            <td>Heward-Mills, Dag; Parker, Hershel</td><td>Parchment House</td><td><nobr>1997</nobr></td><td>English</td><td>20</td>
            <td><nobr><a href="/file.php?id=1">60 kB</a></nobr></td><td>epub</td><td><nobr><a href="/ads.php?md5=ceea">1</a></nobr></td></tr>
            <tr><td><script>ads</script></td><td></td></tr></tbody></table>"#;
        let found = libgen(page);
        assert_eq!(found.len(), 1);
        let (m, cover) = &found[0];
        assert_eq!((m.title.as_str(), m.author.as_str(), m.published.as_str()), ("Frugality", "Dag Heward-Mills, Hershel Parker", "1997"));
        assert_eq!(cover.as_deref(), Some("/covers/4502000/ceea.jpg"));
    }

    #[test]
    fn keeps_the_matches_nearest_to_the_book() {
        let book = |title: &str, author: &str| (Match { title: title.into(), author: author.into(), ..Match::default() }, ());
        let found = vec![book("Core Concepts of Shepherding", "Dag Heward-Mills"), book("The Art of Shepherding: A Manual", "Dag Heward-Mills"), book("The Art of Shepherding", "Unknown Author"), book("The Art Of Shepherding", "Dag Heward-Mills")];
        let near: Vec<String> = nearest("The Art of Shepherding", "Dag Heward-Mills", found).into_iter().map(|(m, ())| m.title).collect();
        assert_eq!(near, ["The Art Of Shepherding", "The Art of Shepherding: A Manual"]);
        assert_eq!(nearest("Moby-Dick; or, The Whale", "", vec![book("Moby Dick", "Herman Melville")]).len(), 1);
        for (title, author, other) in [("Les Miserables", "Victor Hugo", "Les Misérables"), ("Les Mise\u{301}rables", "Victor Hugo", "Les Misérables"), ("Wuthering Heights", "Bronte", "Wuthering Heights")] {
            assert_eq!(nearest(title, author, vec![book(other, "Victor Hugo"), book(other, "Emily Brontë")]).len(), 1, "{title}");
        }
        assert_eq!(nearest("ข้างหลังภาพ", "", vec![book("ข้าง", "")]).len(), 0);
    }

    #[test]
    fn a_match_fills_only_the_ticked_fields() {
        let mut job = Job::new(BookRow { title: "anna karenina".into(), author: "Tolstoy, Leo".into(), tags: vec!["History, Ancient".into()], ..BookRow::default() });
        job.found(vec![Match { title: "Anna Karenina".into(), author: "Leo Tolstoy".into(), published: "1878".into(), ..Match::default() }]);
        job.take[1] = false;
        let meta = job.merged().unwrap();
        assert_eq!((meta.title.as_str(), meta.author.as_str(), meta.published.as_str(), meta.series.as_str()), ("Anna Karenina", "Tolstoy, Leo", "1878", ""));
        assert_eq!(meta.tags, ["History, Ancient"]);
    }

    #[test]
    fn a_series_brings_its_own_number() {
        let merged = |held: (&str, f64), found: (&str, f64), take: bool| {
            let mut job = Job::new(BookRow { series: held.0.into(), series_index: held.1, ..BookRow::default() });
            job.found(vec![Match { series: found.0.into(), series_index: found.1, ..Match::default() }]);
            job.take[5] = take;
            let meta = job.merged().unwrap();
            (meta.series, meta.series_index)
        };
        let is = |series: &str, number: f64| (series.to_string(), number);
        assert_eq!(merged(("Penguin", 12.0), ("Barsetshire", 2.0), true), is("Barsetshire", 2.0));
        assert_eq!(merged(("Penguin", 12.0), ("Barsetshire", 0.0), true), is("Barsetshire", 0.0));
        assert_eq!(merged(("Barsetshire", 2.0), ("Barsetshire", 0.0), true), is("Barsetshire", 2.0));
        assert_eq!(merged(("émile zola", 2.0), ("Émile Zola", 0.0), true), is("Émile Zola", 2.0));
        assert_eq!(merged(("Penguin", 12.0), ("", 0.0), true), is("Penguin", 12.0));
        assert_eq!(merged(("Penguin", 12.0), ("Barsetshire", 2.0), false), is("Penguin", 12.0));
    }

    #[test]
    fn each_source_adds_its_matches() {
        let titled = |title: &str| Ok(vec![Match { title: title.into(), ..Match::default() }]);
        let none = || Ok(Vec::new());
        let mut job = Job::new(BookRow::default());
        job.hear(OPEN_LIBRARY, none());
        assert!(job.searching());
        job.hear(APPLE_BOOKS, Ok(vec![Match::default(); 2]));
        job.pick = 1;
        job.hear(GOODREADS, titled("late"));
        job.hear(LIBGEN, Err("down".into()));
        assert_eq!((job.pick, job.matches.len(), job.waiting), (1, 3, 0));

        for (seen, order) in [(false, [APPLE_BOOKS, GOODREADS, LIBGEN]), (true, [LIBGEN, GOODREADS, APPLE_BOOKS])] {
            let mut job = Job::new(BookRow::default());
            for source in [LIBGEN, GOODREADS, APPLE_BOOKS] {
                job.hear(source, Ok(vec![Match { source, ..Match::default() }]));
                job.seen = seen;
            }
            assert_eq!(job.matches.iter().map(|m| m.source).collect::<Vec<_>>(), order);
        }

        let mut job = Job::new(BookRow::default());
        for (source, answer) in [(APPLE_BOOKS, none()), (GOODREADS, Err("down".into())), (OPEN_LIBRARY, none()), (LIBGEN, Err("down".into()))] {
            assert!(job.searching());
            job.hear(source, answer);
        }
        assert!(!job.searching());
        assert_eq!(job.failures, ["Goodreads (down)", "Library Genesis (down)"]);
    }

    #[test]
    fn a_few_searches_run_at_a_time() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        static CLOSED: AtomicUsize = AtomicUsize::new(0);
        let four = |ask: Ask| SOURCES.map(|(source, _)| (source, ask));
        let books: Vec<BookRow> = (0..40).map(|id| BookRow { id, ..BookRow::default() }).collect();
        let (answers, _) = search_all(&books, None, four(|_, _| {
            MOST.fetch_max(NOW.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            NOW.fetch_sub(1, SeqCst);
            Ok(Vec::new())
        }));
        let mut asked: Vec<(i64, &str)> = answers.iter().map(|(id, source, _)| (id, source)).collect();
        asked.sort();
        asked.dedup();
        assert_eq!(asked.len(), 160);
        assert!((2..=4 * SEARCHES).contains(&MOST.load(SeqCst)));

        drop(search_all(&books, None, four(|_, _| {
            CLOSED.fetch_add(1, SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            Ok(Vec::new())
        })));
        std::thread::sleep(Duration::from_millis(400));
        assert!(CLOSED.load(SeqCst) < 160);
    }

    #[test]
    fn a_book_that_the_user_skips_leaves_the_queue() {
        static GATE: Mutex<()> = Mutex::new(());
        let gate = GATE.lock().unwrap();
        let books: Vec<BookRow> = (0..10).map(|id| BookRow { id, ..BookRow::default() }).collect();
        let (answers, queues) = search_all(&books, None, SOURCES.map(|(source, _)| {
            (source, (|_, _| {
                drop(GATE.lock());
                Ok(Vec::new())
            }) as Ask)
        }));
        while queues.iter().any(|queue| queue.lock().unwrap().len() > 10 - SEARCHES) {
            std::thread::yield_now();
        }
        let mut app = App::blank(std::env::temp_dir());
        let unasked = channel().1;
        app.fetch = Some(Fetch { jobs: books.into_iter().map(Job::new).collect(), at: 9, failed: false, answers: unasked, queues });
        next(&mut app);
        drop(gate);
        let mut asked: Vec<(i64, &str)> = answers.iter().map(|(id, source, _)| (id, source)).collect();
        asked.sort();
        assert_eq!(asked.len(), 36);
        assert!(asked.iter().all(|(id, _)| *id != 9));
    }

    #[test]
    fn a_slow_source_holds_back_no_other() {
        let mut sources = SOURCES.map(|(source, _)| (source, (|_, _| Ok(vec![Match::default()])) as Ask));
        sources[1].1 = |_, _| panic!("a page that Ribbon cannot read");
        sources[3].1 = |_, _| {
            std::thread::sleep(Duration::from_secs(2));
            Ok(Vec::new())
        };
        let books: Vec<BookRow> = (0..10).map(|id| BookRow { id, ..BookRow::default() }).collect();
        let (answers, _) = search_all(&books, None, sources);
        for _ in 0..30 {
            let (_, source, answer) = answers.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(answer.is_err(), source == GOODREADS);
        }
    }

    #[test]
    fn apply_keeps_the_books_that_it_did_not_save() {
        let root = std::env::temp_dir().join(format!("ribbon-check-fetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = App::blank(root.clone());
        let lib = crate::library::Library::open(&root.join("Books")).unwrap();
        for title in ["one", "two", "three"] {
            lib.db.add_book(&format!("{title}.epub"), "epub", &Meta { title: title.into(), ..Meta::default() }, (1, 1), None, 0).unwrap();
        }
        let books = lib.db.books().unwrap();
        let id = |title: &str| books.iter().find(|b| b.title == title).unwrap().id;
        let (one, two, three) = (id("one"), id("two"), id("three"));
        app.lib = Some(lib);
        app.refresh();
        let (send, answers) = channel();
        app.fetch = Some(Fetch { jobs: books.into_iter().map(Job::new).collect(), at: 1, failed: false, answers, queues: Vec::new() });
        let titled = |title: &str| Ok(vec![Match { title: title.into(), ..Match::default() }]);

        send.send((one, APPLE_BOOKS, titled("New one"))).unwrap();
        assert!(poll(&mut app));
        let disk = rusqlite::Connection::open(root.join("Books").join(crate::library::DB_NAME)).unwrap();
        disk.execute_batch("CREATE TRIGGER full BEFORE UPDATE ON books BEGIN SELECT RAISE(ABORT, 'disk is full'); END;").unwrap();
        app.fetch.as_mut().unwrap().jobs.iter_mut().for_each(|job| job.take[1] = false);
        for all in [false, true] {
            app.fetch.as_mut().unwrap().at = 0;
            apply(&mut app, all);
            let jobs = &app.fetch.as_ref().unwrap().jobs;
            assert!(jobs.len() == 3 && jobs.iter().all(|job| !job.take[1]));
            assert!(app.notice.as_ref().is_some_and(|notice| notice.contains("disk is full")));
        }
        disk.execute_batch("DROP TRIGGER full;").unwrap();
        apply(&mut app, true);
        assert_eq!(app.notice.replace("Two books have no file.".into()), None);
        assert!(app.data.books.iter().any(|b| b.title == "New one"));
        let fetch = app.fetch.as_ref().expect("the dialog stays open");
        assert_eq!((fetch.jobs.len(), fetch.at), (2, 0));

        send.send((two, APPLE_BOOKS, titled("New two"))).unwrap();
        assert!(poll(&mut app));
        apply(&mut app, true);
        for (source, _) in SOURCES {
            send.send((three, source, Err("no".into()))).unwrap();
        }
        assert!(poll(&mut app));
        apply(&mut app, true);
        assert!(app.fetch.is_none() && app.notice.is_some());
        let mut titles: Vec<&str> = app.data.books.iter().map(|b| b.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["New one", "New two", "three"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn jpeg(height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(60, height).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn only_the_shown_book_and_the_next_hold_pixels() {
        let mut app = App::blank(std::env::temp_dir());
        let (woke, wakes) = channel();
        app.waker = Some(Arc::new(move || woke.send(()).unwrap()));
        let jobs = (0..4).map(|id| {
            let mut job = Job::new(BookRow { id, ..BookRow::default() });
            job.found([Some(jpeg(90)), None, Some(b"not a picture".to_vec())].map(|cover| Match { cover, ..Match::default() }).into());
            job
        }).collect();
        app.fetch = Some(Fetch { jobs, at: 0, failed: false, answers: channel().1, queues: Vec::new() });
        for (at, broken, near) in [(0, 2, [true, true, false, false]), (2, 2, [false, false, true, true]), (3, 0, [false, false, false, true])] {
            app.fetch.as_mut().unwrap().at = at;
            poll(&mut app);
            for _ in 0..broken {
                wakes.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            assert_eq!(poll(&mut app), broken > 0);
            let jobs = &app.fetch.as_ref().unwrap().jobs;
            assert_eq!(jobs.iter().map(|job| job.matches[0].picture.is_some()).collect::<Vec<_>>(), near);
            assert!(jobs.iter().all(|job| job.matches[1].picture.is_none() && job.matches[2].picture.is_none()));
            assert!(jobs[at].matches[2].cover.is_none());
            let shown = jobs[at].matches[0].picture.as_ref().unwrap();
            while shown.pixels.size() != (60, 90) {
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn apply_to_all_gives_each_book_its_own_cover() {
        let root = std::env::temp_dir().join(format!("ribbon-check-fetch-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = App::blank(root.clone());
        let lib = crate::library::Library::open(&root.join("Books")).unwrap();
        let old = jpeg(50);
        // A cover that is not a picture, no cover, and a cover that the user does not take keep the old one.
        let cases = [(Some(jpeg(90)), true, jpeg(90)), (Some(b"not a picture".to_vec()), true, old.clone()), (Some(jpeg(91)), true, jpeg(91)), (None, true, old.clone()), (Some(jpeg(92)), false, old.clone()), (Some(jpeg(93)), true, jpeg(93))];
        for i in 0..cases.len() {
            lib.db.add_book(&format!("{i}.epub"), "epub", &Meta { title: i.to_string(), ..Meta::default() }, (1, 1), Some(&old), 0).unwrap();
        }
        let jobs = lib.db.books().unwrap().into_iter().map(|book| {
            let (cover, take, _) = cases[book.title.parse::<usize>().unwrap()].clone();
            let mut job = Job { take_cover: take, ..Job::new(book) };
            job.found(vec![Match { author: "New".into(), cover, ..Match::default() }]);
            job
        }).collect();
        app.lib = Some(lib);
        app.fetch = Some(Fetch { jobs, at: 0, failed: false, answers: channel().1, queues: Vec::new() });
        apply(&mut app, true);
        let db = &app.lib.as_ref().unwrap().db;
        for book in db.books().unwrap() {
            assert_eq!(book.author, "New");
            assert!(db.cover(book.id).unwrap().as_ref() == Some(&cases[book.title.parse::<usize>().unwrap()].2), "book {}", book.title);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn queries_keep_letters_of_any_script() {
        assert_eq!(query("Anna Karenina: Tolstoy, Leo"), "Anna+Karenina+Tolstoy+Leo");
        assert_eq!(query("Brontë"), "Bront%C3%AB");
        assert_eq!(query("Bronte\u{308}"), "Bront%C3%AB");
        assert_eq!(query("I ❤\u{fe0f} Books"), "I+Books");
        for title in ["ข้างหลังภาพ", "เด็ก", "सत्य के प्रयोग", "ශ්\u{200d}රී ලංකා"] {
            assert_eq!(query(title).split('+').count(), title.split(' ').count(), "{title}");
        }
    }
}
