//! Fetch metadata: look the chosen books up at Open Library and Google Books, show what was
//! found beside what the library has, and write in the parts the reader ticks.

use crate::book::Meta;
use crate::library::db::BookRow;
use crate::state::{App, Screen, decode};
use crate::theme::{self, Palette, RADIUS_COVER, face, italic, tabular};
use crate::ui;
use crate::views;
use rune::{El, Key, KeyEvent, Pixels, Waker, col, el, row, text};
use serde_json::Value;
use std::sync::mpsc::{Receiver, channel};

pub const OPEN_LIBRARY: &str = "Open Library";
pub const GOOGLE_BOOKS: &str = "Google Books";

/// What a source says about a book. An empty field is one it does not have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub source: &'static str,
    pub title: String,
    pub author: String,
    pub translator: String,
    pub published: String,
    pub tags: Vec<String>,
    pub series: String,
    pub description: String,
    pub cover: Option<Vec<u8>>,
}

pub enum Search {
    Searching,
    Found(Vec<Match>),
    Failed(String),
}

/// The parts of a match that can go into the library, in the order the screen lists them.
pub const FIELDS: [&str; 7] = ["Title", "Author", "Translator", "Published", "Tags", "Series", "Description"];

pub struct Job {
    pub book: BookRow,
    pub search: Search,
    /// Which match is on screen.
    pub pick: usize,
    /// Which fields to take, by their place in `FIELDS`.
    pub take: [bool; 7],
    pub take_cover: bool,
    /// The covers of the matches, decoded once they arrive.
    covers: Vec<Option<Pixels>>,
}

pub struct Fetch {
    pub jobs: Vec<Job>,
    pub at: usize,
    answers: Receiver<(i64, Result<Vec<Match>, String>)>,
}

impl Match {
    fn field(&self, i: usize) -> String {
        match i {
            0 => self.title.clone(),
            1 => self.author.clone(),
            2 => self.translator.clone(),
            3 => self.published.clone(),
            4 => self.tags.join(", "),
            5 => self.series.clone(),
            _ => self.description.clone(),
        }
    }
}

fn held(book: &BookRow, i: usize) -> String {
    match i {
        0 => book.title.clone(),
        1 => book.author.clone(),
        2 => book.translator.clone(),
        3 => book.published.clone(),
        4 => book.tags.join(", "),
        5 => book.series.clone(),
        _ => book.description.clone(),
    }
}

impl Job {
    pub fn new(book: BookRow) -> Job {
        Job { book, search: Search::Searching, pick: 0, take: [true; 7], take_cover: true, covers: Vec::new() }
    }

    pub fn found(&mut self, matches: Vec<Match>) {
        self.covers = matches.iter().map(|m| m.cover.as_deref().and_then(decode)).collect();
        self.search = Search::Found(matches);
        self.pick = 0;
    }

    fn shown(&self) -> Option<&Match> {
        match &self.search {
            Search::Found(matches) => matches.get(self.pick),
            _ => None,
        }
    }

    fn count(&self) -> usize {
        match &self.search {
            Search::Found(matches) => matches.len(),
            _ => 0,
        }
    }

    /// The book's details with the ticked parts of the match on screen written in.
    fn merged(&self) -> Option<(Meta, Option<&[u8]>)> {
        let found = self.shown()?;
        let pick = |i: usize| if self.take[i] && !found.field(i).is_empty() { found.field(i) } else { held(&self.book, i) };
        let meta = Meta {
            title: pick(0),
            author: pick(1),
            translator: pick(2),
            published: pick(3),
            tags: pick(4).split(", ").filter(|t| !t.is_empty()).map(String::from).collect(),
            series: pick(5),
            series_index: self.book.series_index,
            description: pick(6),
            language: String::new(),
        };
        Some((meta, found.cover.as_deref().filter(|_| self.take_cover)))
    }
}

impl Fetch {
    /// Starts a search for each book on a thread of its own. A scene searches for nothing.
    pub fn start(books: Vec<BookRow>, waker: Option<Waker>, demo: bool) -> Fetch {
        let (send, answers) = channel();
        for book in books.iter().filter(|_| !demo) {
            let (send, waker, id, title, author) = (send.clone(), waker.clone(), book.id, book.title.clone(), book.author.clone());
            std::thread::spawn(move || {
                let _ = send.send((id, search(&title, &author)));
                if let Some(wake) = waker {
                    wake();
                }
            });
        }
        Fetch { jobs: books.into_iter().map(Job::new).collect(), at: 0, answers }
    }
}

/// Takes in the searches that have come back. True when one did.
pub fn poll(s: &mut App) -> bool {
    let Some(fetch) = &mut s.fetch else { return false };
    let mut changed = false;
    while let Ok((id, answer)) = fetch.answers.try_recv() {
        if let Some(job) = fetch.jobs.iter_mut().find(|j| j.book.id == id) {
            match answer {
                Ok(matches) => job.found(matches),
                Err(e) => job.search = Search::Failed(e),
            }
            changed = true;
        }
    }
    changed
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
    s.screen = Screen::Library;
    s.refresh();
}

fn step_match(s: &mut App, by: isize) {
    if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
        let count = job.count().max(1) as isize;
        job.pick = (job.pick as isize + by).rem_euclid(count) as usize;
    }
}

/// Writes one job's ticked fields into the library.
fn write(s: &App, job: &Job) -> Result<(), String> {
    let (Some(lib), Some((meta, cover))) = (&s.lib, job.merged()) else { return Ok(()) };
    lib.db.set_meta(job.book.id, &meta).map_err(|e| e.to_string())?;
    if let Some(cover) = cover.and_then(crate::library::thumbnail) {
        lib.db.set_cover(job.book.id, &cover).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Drops the job on screen and moves to the next; with none left, goes back to the library.
fn next(s: &mut App) {
    let Some(fetch) = &mut s.fetch else { return };
    if fetch.at < fetch.jobs.len() {
        let done = fetch.jobs.remove(fetch.at);
        s.covers.remove(&done.book.id);
    }
    fetch.at = fetch.at.min(fetch.jobs.len().saturating_sub(1));
    if fetch.jobs.is_empty() {
        leave(s);
    }
}

fn apply(s: &mut App, all: bool) {
    let Some(fetch) = &s.fetch else { return };
    let chosen: Vec<&Job> = if all { fetch.jobs.iter().collect() } else { fetch.jobs.get(fetch.at).into_iter().collect() };
    if let Err(e) = chosen.into_iter().try_for_each(|job| write(s, job)) {
        s.notice = Some(e);
    }
    if all {
        for job in s.fetch.iter().flat_map(|f| &f.jobs) {
            s.covers.remove(&job.book.id);
        }
        leave(s);
    } else {
        next(s);
    }
}

pub fn view(s: &App) -> El {
    let p = Palette::day();
    let Some(fetch) = &s.fetch else { return el() };
    let list = col().children(fetch.jobs.iter().enumerate().map(|(i, job)| {
        let state = match &job.search {
            Search::Searching => "searching…".to_string(),
            Search::Failed(_) => "no answer".to_string(),
            Search::Found(matches) if matches.is_empty() => "no match".to_string(),
            Search::Found(matches) => views::plural(matches.len(), "match", "matches"),
        };
        ui::nav_row(format!("job-{}", job.book.id), &job.book.title, state, i == fetch.at, &p).on_press(move |s: &mut App| {
            if let Some(fetch) = &mut s.fetch {
                fetch.at = i;
            }
        })
    }));
    let sources = format!("{}. {OPEN_LIBRARY} and {GOOGLE_BOOKS}.", views::plural(fetch.jobs.len(), "book", "books"));
    let side = col().key("jobs").w(300.0).h_full().px(12.0).pt(28.0).pb(24.0).gap(20.0).fill(p.plinth)
        .child(col().px(8.0).gap(4.0).window_drag()
            .child(text("Fetch metadata").font(face(15.0, 600.0, 20.0)).color(p.ink))
            .child(text(sources).font(face(13.0, 400.0, 18.0)).color(p.label).w_full().wrap()))
        .child(list);
    let Some(job) = fetch.jobs.get(fetch.at) else { return row().w_full().h_full().child(side) };
    row().key("fetch").w_full().h_full().fill(p.wall).child(side).child(detail(s, fetch, job, &p))
}

fn detail(s: &App, fetch: &Fetch, job: &Job, p: &Palette) -> El {
    let found = job.shown();
    let mut page = col().key("match").grow(1.0).min_w(0.0).h_full().px(40.0).pt(28.0).pb(24.0).gap(28.0);
    if let Some(found) = found {
        page = page.child(covers(s, job, found, p)).child(fields(job, found, p));
    } else {
        let words = match &job.search {
            Search::Searching => "Searching…".to_string(),
            Search::Failed(e) => format!("The search did not come back: {e}"),
            Search::Found(_) => "Nothing found for this book. Edit its title or author and try again.".to_string(),
        };
        page = page.child(text(words).font(face(13.0, 400.0, 19.0)).color(p.label).w_full().wrap());
    }
    let place = if job.count() > 0 { format!("Match {} of {}", job.pick + 1, job.count()) } else { String::new() };
    let mut counter = row().key("match-count").h(32.0).center_y().child(text(place).font(tabular(face(13.0, 400.0, 16.0))).color(p.label));
    if job.count() > 1 {
        counter = counter.role("button").label("Next match").on_press(|s: &mut App| step_match(s, 1));
    }
    let mut buttons = row().gap(12.0).child(ui::button("skip", "Skip", s).on_press(next));
    if found.is_some() {
        buttons = buttons.child(ui::button("apply", "Apply to this book", s).on_press(|s: &mut App| apply(s, false)));
    }
    if fetch.jobs.len() > 1 && fetch.jobs.iter().any(|j| j.count() > 0) {
        buttons = buttons.child(ui::primary("apply-all", format!("Apply to all {}", fetch.jobs.len())).on_press(|s: &mut App| apply(s, true)));
    }
    page.child(row().grow(1.0).min_h(0.0).items_end().justify_between().child(counter).child(buttons))
}

/// The two covers to choose between: the one found, and the one the library has.
fn covers(s: &App, job: &Job, found: &Match, p: &Palette) -> El {
    let chosen = |on: bool, frame: El| if on { frame.box_shadow(theme::ring(2.0, p.wall)).box_shadow(theme::ring(4.0, p.ink)) } else { frame };
    let tile = |key: &'static str, picture: El, caption: &str, on: bool, take: bool| {
        col().key(key).role("radio").checked(on).w(96.0).gap(10.0)
            .child(chosen(on, el().size(96.0, 144.0).radius(RADIUS_COVER).child(picture)))
            .child(text(caption).font(face(12.0, 400.0, 16.0)).color(if on { p.ink } else { p.label }))
            .on_press(move |s: &mut App| {
                if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
                    job.take_cover = take;
                }
            })
    };
    let mut choices = row().gap(24.0);
    if let Some(Some(pixels)) = job.covers.get(job.pick) {
        let picture = el().size(96.0, 144.0).pixels_fit(pixels, rune::SurfaceFit::Fill).clip_rounded(RADIUS_COVER);
        choices = choices.child(tile("cover-found", picture, found.source, job.take_cover, true));
    }
    let has = s.covers.contains_key(&job.book.id);
    let mine = views::cover(s, &job.book, 96.0, 144.0, false);
    let kept = !job.take_cover || !matches!(job.covers.get(job.pick), Some(Some(_)));
    choices = choices.child(tile("cover-kept", mine, if has { "In your library" } else { "None in the file" }, kept, false));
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
        let on = job.take[i] && !value.is_empty();
        let long = *name == "Description";
        let found_cell = if value.is_empty() {
            text("Nothing found").font(face(13.0, 400.0, 16.0)).color(p.label)
        } else {
            text(value).font(face(13.0, 400.0, if long { 19.0 } else { 16.0 })).color(p.ink).wrap().max_lines(if long { 6 } else { 2 })
        };
        let line = row().key(format!("field-{name}")).role("checkbox").checked(on).min_h(38.0).gap(16.0).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
            .child(ui::checkbox(on))
            .child(text(*name).font(italic(12.0, 16.0)).color(p.label).w(88.0))
            .child(text(dash(held(&job.book, i))).font(face(13.0, 400.0, 16.0)).color(p.label).w(150.0).truncate())
            .child(found_cell.grow(1.0).min_w(0.0))
            .on_press(move |s: &mut App| {
                if let Some(job) = s.fetch.as_mut().and_then(|f| f.jobs.get_mut(f.at)) {
                    job.take[i] = !job.take[i];
                }
            });
        if long { line.items_start().py(10.0) } else { line.center_y() }
    });
    col().key("fields").child(head).children(rows)
}

/// Asks both sources about a book. One source's failure does not lose the other's answer.
fn search(title: &str, author: &str) -> Result<Vec<Match>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).build().into();
    let get = |url: &str| -> Result<Vec<u8>, String> {
        let mut answer = agent.get(url).header("User-Agent", "Ribbon/0.1 (ebook reader)").call().map_err(|e| e.to_string())?;
        answer.body_mut().read_to_vec().map_err(|e| e.to_string())
    };
    let json = |url: &str| get(url).and_then(|body| serde_json::from_slice::<Value>(&body).map_err(|e| e.to_string()));
    let words = query(&format!("{title} {author}"));
    let open = json(&format!("https://openlibrary.org/search.json?q={words}&lang=en&limit=2&fields=key,title,author_name,first_publish_year,subject,cover_i,editions,editions.title")).map(|found| {
        open_library(&found).into_iter().map(|(mut m, work, cover)| {
            m.description = json(&format!("https://openlibrary.org{work}.json")).map(|w| description(&w)).unwrap_or_default();
            m.cover = cover.and_then(|id| get(&format!("https://covers.openlibrary.org/b/id/{id}-L.jpg")).ok());
            m
        }).collect::<Vec<_>>()
    });
    // Google refuses requests with no key once a shared daily allowance is spent; a key in
    // RIBBON_GOOGLE_BOOKS_KEY gets the app its own.
    let key = std::env::var("RIBBON_GOOGLE_BOOKS_KEY").map(|key| format!("&key={key}")).unwrap_or_default();
    let google = json(&format!("https://www.googleapis.com/books/v1/volumes?q={words}&maxResults=2{key}")).map(|found| {
        google_books(&found).into_iter().map(|(mut m, cover)| {
            m.cover = cover.and_then(|url| get(&url.replace("http://", "https://")).ok());
            m
        }).collect::<Vec<_>>()
    });
    match (open, google) {
        (Err(a), Err(b)) => Err(format!("{OPEN_LIBRARY}: {a}. {GOOGLE_BOOKS}: {b}")),
        (open, google) => Ok(open.into_iter().chain(google).flatten().collect()),
    }
}

/// Words for a query string: letters and digits, joined by `+`.
fn query(words: &str) -> String {
    let plain: String = words.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    plain.split_whitespace().map(|w| w.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>()).collect::<Vec<_>>().join("+")
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// The matches in an Open Library search answer, each with its work's path and cover number.
fn open_library(found: &Value) -> Vec<(Match, String, Option<u64>)> {
    found["docs"].as_array().into_iter().flatten().map(|doc| {
        let mut tags = strings(&doc["subject"]);
        // Open Library lists dozens of subjects; the short plain ones read as tags.
        tags.retain(|t| t.len() <= 24 && !t.contains(':') && !t.contains('/') && !t.contains('_'));
        tags.truncate(4);
        let m = Match {
            source: OPEN_LIBRARY,
            // A work is filed under its first title; the edition in the asked language has the one to show.
            title: doc["editions"]["docs"][0]["title"].as_str().or(doc["title"].as_str()).unwrap_or_default().to_string(),
            author: strings(&doc["author_name"]).join(", "),
            published: doc["first_publish_year"].as_u64().map(|y| y.to_string()).unwrap_or_default(),
            tags,
            ..Match::default()
        };
        (m, doc["key"].as_str().unwrap_or_default().to_string(), doc["cover_i"].as_u64())
    }).collect()
}

/// A work's description, which Open Library gives as a string or as an object holding one.
fn description(work: &Value) -> String {
    let words = work["description"].as_str().or_else(|| work["description"]["value"].as_str()).unwrap_or_default();
    crate::book::html::squash(&words.split("----------").next().unwrap_or_default().replace(['*', '_'], ""))
}

/// The matches in a Google Books search answer, each with the address of its cover.
fn google_books(found: &Value) -> Vec<(Match, Option<String>)> {
    found["items"].as_array().into_iter().flatten().map(|item| {
        let info = &item["volumeInfo"];
        let m = Match {
            source: GOOGLE_BOOKS,
            title: info["title"].as_str().unwrap_or_default().to_string(),
            author: strings(&info["authors"]).join(", "),
            published: info["publishedDate"].as_str().unwrap_or_default().chars().take(4).collect(),
            tags: strings(&info["categories"]),
            description: crate::book::html::squash(info["description"].as_str().unwrap_or_default()),
            ..Match::default()
        };
        (m, info["imageLinks"]["thumbnail"].as_str().map(String::from))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_open_library_answer() {
        let answer: Value = serde_json::from_str(r#"{"docs":[{"author_name":["Leo Tolstoy"],"cover_i":2560652,"first_publish_year":1876,"key":"/works/OL267096W","title":"Анна Каренина","editions":{"docs":[{"title":"Anna Karenina"}]},"subject":["Fiction","Adultery","nyt:paperback=2010","FICTION / Classics","Russia","Love stories","Drama"]}]}"#).unwrap();
        let (m, work, cover) = open_library(&answer).remove(0);
        assert_eq!((m.title.as_str(), m.author.as_str(), m.published.as_str()), ("Anna Karenina", "Leo Tolstoy", "1876"));
        assert_eq!(m.tags, ["Fiction", "Adultery", "Russia", "Love stories"]);
        assert_eq!((work.as_str(), cover), ("/works/OL267096W", Some(2560652)));
        assert_eq!(description(&serde_json::json!({"description": {"type": "/type/text", "value": "*A married* woman.\n----------\nSee also"}})), "A married woman.");
        assert_eq!(description(&serde_json::json!({"description": "Plain."})), "Plain.");
    }

    #[test]
    fn reads_a_google_books_answer() {
        let answer: Value = serde_json::from_str(r#"{"items":[{"volumeInfo":{"title":"Crime and Punishment","authors":["Fyodor Dostoyevsky"],"publishedDate":"2001-07-01","description":"A  student\nkills.","categories":["Fiction"],"imageLinks":{"thumbnail":"http://books.google.com/x?id=1"}}}]}"#).unwrap();
        let (m, cover) = google_books(&answer).remove(0);
        assert_eq!((m.title.as_str(), m.author.as_str(), m.published.as_str(), m.description.as_str()), ("Crime and Punishment", "Fyodor Dostoyevsky", "2001", "A student kills."));
        assert_eq!(cover.as_deref(), Some("http://books.google.com/x?id=1"));
        assert!(google_books(&serde_json::json!({"error": {"code": 429}})).is_empty());
    }

    #[test]
    fn a_match_fills_only_the_ticked_fields() {
        let mut job = Job::new(BookRow { title: "anna karenina".into(), author: "Tolstoy, Leo".into(), ..BookRow::default() });
        job.found(vec![Match { title: "Anna Karenina".into(), author: "Leo Tolstoy".into(), published: "1878".into(), ..Match::default() }]);
        job.take[1] = false;
        let (meta, cover) = job.merged().unwrap();
        assert_eq!((meta.title.as_str(), meta.author.as_str(), meta.published.as_str(), meta.series.as_str()), ("Anna Karenina", "Tolstoy, Leo", "1878", ""));
        assert!(cover.is_none());
    }

    #[test]
    fn queries_keep_letters_of_any_script() {
        assert_eq!(query("Anna Karenina: Tolstoy, Leo"), "Anna+Karenina+Tolstoy+Leo");
        assert_eq!(query("Brontë"), "Bront%C3%AB");
    }
}
