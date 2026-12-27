use crate::book::html::{self, Token};
use crate::fetch::AGENT;
use crate::library::KNOWN;
use crate::state::{App, Nav};
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face};
use crate::ui;
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Waker, col, row, text};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

pub const SOURCE: &str = "Project Gutenberg";
const SITE: &str = "https://www.gutenberg.org";
const EPUB: &str = "application/epub+zip";
/// Books with many pictures are larger than the 10 MB that ureq reads.
const LARGEST: u64 = 1 << 30;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Book {
    pub title: String,
    pub author: String,
    pub page: String,
}

pub enum Results {
    Idle,
    Searching,
    Found(Vec<Book>),
    Failed(String),
}

enum Answer {
    Found {
        ask: u64,
        result: Result<Vec<Book>, String>,
    },
    Fetched {
        key: String,
        result: Result<Vec<u8>, String>,
    },
}

pub struct Find {
    pub query: TextEdit,
    pub results: Results,
    pub getting: BTreeSet<String>,
    pub added: BTreeSet<String>,
    failed: BTreeMap<String, String>,
    send: Sender<Answer>,
    answers: Receiver<Answer>,
    waker: Option<Waker>,
    asks: u64,
}

impl Find {
    pub fn new(waker: Option<Waker>) -> Find {
        let (send, answers) = channel();
        Find {
            query: TextEdit::new(""),
            results: Results::Idle,
            getting: BTreeSet::new(),
            added: BTreeSet::new(),
            failed: BTreeMap::new(),
            send,
            answers,
            waker,
            asks: 0,
        }
    }

    fn ask(&mut self, query: String) {
        self.asks += 1;
        let (ask, send, waker) = (self.asks, self.send.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let _ = send.send(Answer::Found {
                ask,
                result: search(&query),
            });
            if let Some(wake) = waker {
                wake();
            }
        });
        self.results = Results::Searching;
        self.failed.clear();
    }

    fn fetch(&mut self, book: &Book) {
        let key = book.page.clone();
        if !self.getting.insert(key.clone()) {
            return;
        }
        self.failed.remove(&key);
        let (send, waker) = (self.send.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let result = fetch_epub(&key);
            let _ = send.send(Answer::Fetched { key, result });
            if let Some(wake) = waker {
                wake();
            }
        });
    }
}

pub fn poll(s: &mut App) -> bool {
    let Some(find) = &mut s.find else {
        return false;
    };
    let mut changed = false;
    let mut done = Vec::new();
    while let Ok(answer) = find.answers.try_recv() {
        match answer {
            Answer::Found { ask, result } => {
                if ask == find.asks {
                    find.results = match result {
                        Ok(found) => Results::Found(found),
                        Err(e) => Results::Failed(e),
                    };
                }
            }
            Answer::Fetched { key, result } => {
                find.getting.remove(&key);
                done.push((key, result));
            }
        }
        changed = true;
    }
    for (key, result) in done {
        take_in(s, key, result);
    }
    changed
}

fn take_in(s: &mut App, key: String, result: Result<Vec<u8>, String>) {
    let added = result.and_then(|bytes| add(s, &bytes));
    if added.is_ok() {
        s.refresh();
    }
    let Some(find) = &mut s.find else { return };
    match added {
        Ok(()) => {
            find.added.insert(key);
        }
        Err(e) if matches!(&find.results, Results::Found(found) if found.iter().any(|book| book.page == key)) => {
            find.failed.insert(key, e);
        }
        Err(e) => s.notice = Some(e),
    }
}

fn add(s: &App, bytes: &[u8]) -> Result<(), String> {
    let Some(lib) = &s.lib else { return Ok(()) };
    let shelf = match &s.nav {
        Nav::Shelf(shelf) => shelf.as_str(),
        _ => "",
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let scratch = std::env::temp_dir().join(format!("ribbon-find-{}-{stamp}.epub", std::process::id()));
    let added = std::fs::write(&scratch, bytes)
        .map_err(|e| e.to_string())
        .and_then(|()| lib.add(&scratch, shelf, s.time()));
    let _ = std::fs::remove_file(&scratch);
    match added {
        Err(e) if e != KNOWN => Err(format!("Could not add this book: {e}")),
        _ => Ok(()),
    }
}

pub fn on_key(s: &mut App, event: &KeyEvent) -> bool {
    match event.key {
        Key::Escape => s.find = None,
        _ => return false,
    }
    true
}

pub fn open(s: &mut App) {
    if s.demo {
        return;
    }
    s.find = Some(Find::new(s.waker.clone()));
}

pub fn ask(s: &mut App) {
    let Some(find) = &mut s.find else { return };
    let query = find.query.text.trim().to_string();
    if query.is_empty() {
        return;
    }
    find.ask(query);
}

pub fn download(s: &mut App, page: &str) {
    let Some(find) = &mut s.find else { return };
    let Results::Found(found) = &find.results else {
        return;
    };
    let Some(book) = found.iter().find(|b| b.page == page).cloned() else {
        return;
    };
    find.fetch(&book);
}

pub fn view(s: &App) -> Option<El> {
    let p = Palette::day();
    let find = s.find.as_ref()?;
    let field = ui::search_field(
        "find-query",
        &find.query,
        "Search Project Gutenberg",
        420.0,
        find_query,
    );
    let search = ui::primary("find-go", "Search")
        .default_button()
        .on_press(ask);
    let body = match &find.results {
        Results::Idle => words(
            &format!(
                "Public-domain books from {SOURCE}. Ribbon downloads the EPUB and puts it in your library."
            ),
            &p,
        ),
        Results::Searching => words("Searching…", &p),
        Results::Failed(e) => words(&format!("The search did not come back: {e}"), &p),
        Results::Found(found) if found.is_empty() => words("Nothing found. Try other words.", &p),
        Results::Found(found) => col()
            .gap(4.0)
            .children(found.iter().map(|book| result(find, book, &p)))
            .scroll(ScrollSpec::default())
            .shrink()
            .min_h(0.0),
    };
    let head = row().gap(12.0).center_y().child(field).child(search);
    let card = col()
        .key("find")
        .w(640.0)
        .max_h(720.0)
        .px(40.0)
        .pt(28.0)
        .pb(24.0)
        .gap(20.0)
        .child(head)
        .child(body);
    Some(ui::dialog(
        card.shrink()
            .min_h(0.0)
            .radius(RADIUS_SHEET)
            .fill(p.wall)
            .clip_rounded(RADIUS_SHEET),
        leave,
    ))
}

fn leave(s: &mut App) {
    s.find = None;
}

fn find_query(s: &mut App) -> &mut TextEdit {
    s.find
        .as_mut()
        .map(|f| &mut f.query)
        .unwrap_or_else(|| unreachable!())
}

fn words(said: &str, p: &Palette) -> El {
    text(said.to_string())
        .font(face(13.0, 400.0, 19.0))
        .color(p.label)
        .w_full()
        .wrap()
}

fn result(find: &Find, book: &Book, p: &Palette) -> El {
    let key = book.page.clone();
    let (label, done) = if find.added.contains(&book.page) {
        ("Added", true)
    } else if find.getting.contains(&book.page) {
        ("Downloading…", true)
    } else {
        ("Download", false)
    };
    let caption = col().gap(2.0).child(
        text(&book.title)
            .font(face(13.0, 500.0, 18.0))
            .color(p.ink)
            .w_full()
            .truncate(),
    );
    let caption = if book.author.is_empty() {
        caption
    } else {
        caption.child(
            text(&book.author)
                .font(face(12.0, 400.0, 16.0))
                .color(p.label)
                .w_full()
                .truncate(),
        )
    };
    let caption = caption.children(find.failed.get(&book.page).map(|e| {
        text(e)
            .font(face(12.0, 400.0, 16.0))
            .color(theme::ribbon())
            .w_full()
            .wrap()
    }));
    let button = ui::pressable(
        text(label)
            .font(face(13.0, 500.0, 16.0))
            .color(if done { p.label } else { p.ink })
            .padding(8.0),
    )
    .key(format!("get-{key}"))
    .role("button")
    .label(label)
    .h(32.0)
    .center_y()
    .radius(RADIUS_CONTROL)
    .hover_fill(p.hover())
    .press_on_return()
    .on_press(move |s: &mut App| download(s, &key));
    let button = if done { button.inert() } else { button };
    row()
        .key(format!("found-{}", book.page))
        .gap(16.0)
        .center_y()
        .w_full()
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(caption.grow(1.0).min_w(0.0))
        .child(button)
}

fn get(url: &str, seconds: u64) -> Result<ureq::Body, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into();
    let answer = agent
        .get(url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    Ok(answer.into_body())
}

fn feed(url: &str) -> Result<String, String> {
    get(url, 20)?.read_to_string().map_err(|e| e.to_string())
}

fn search(query: &str) -> Result<Vec<Book>, String> {
    let query = crate::fetch::query(query);
    feed(&format!("{SITE}/ebooks/search.opds/?query={query}")).map(|page| books(&page))
}

fn fetch_epub(page: &str) -> Result<Vec<u8>, String> {
    let broken = |e: String| format!("The download failed: {e}. Try again.");
    let url = epub(&feed(page).map_err(broken)?).ok_or(format!("{SOURCE} has no EPUB of this book. Try another one."))?;
    get(&url, 600)
        .and_then(|mut file| file.with_config().limit(LARGEST).read_to_vec().map_err(|e| e.to_string()))
        .map_err(broken)
}

/// The search feed names the page of each book, and only that page has the links to the files.
fn books(page: &str) -> Vec<Book> {
    let mut out = Vec::new();
    let mut current: Option<Book> = None;
    let mut field: Option<&str> = None;
    for token in html::tokens(page) {
        match token {
            Token::Tag(tag) => match (tag.name.as_ref(), tag.close) {
                ("entry", false) => current = Some(Book::default()),
                ("entry", true) => {
                    if let Some(book) = current.take()
                        && !book.page.is_empty()
                    {
                        out.push(book);
                    }
                }
                ("title", false) if !tag.empty => field = Some("title"),
                ("content", false) if !tag.empty => field = Some("author"),
                ("title" | "content", true) => field = None,
                ("link", false) if tag.attr("rel").as_deref() == Some("subsection") => {
                    if let Some(book) = &mut current
                        && let Some(href) = tag.attr("href").filter(|href| is_book(href))
                    {
                        book.page = resolve(&href);
                    }
                }
                _ => {}
            },
            Token::Text(text) | Token::Literal(text) => {
                if let (Some(field), Some(book)) = (field, &mut current) {
                    match field {
                        "title" => book.title.push_str(text),
                        "author" => book.author.push_str(text),
                        _ => {}
                    }
                }
            }
        }
    }
    for book in &mut out {
        book.title = html::squash(&html::decoded(&book.title));
        book.author = html::squash(&html::decoded(&book.author));
    }
    out
}

/// "/ebooks/2701.opds" is a book. "/ebooks/search.opds/?sort_order=title" is another way to list the answer.
fn is_book(href: &str) -> bool {
    href.rsplit_once("/ebooks/")
        .and_then(|(_, name)| name.strip_suffix(".opds"))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

fn epub(page: &str) -> Option<String> {
    let links: Vec<String> = html::tokens(page)
        .filter_map(|token| match token {
            Token::Tag(tag) if tag.name == "link" => Some(tag),
            _ => None,
        })
        .filter(|tag| tag.attr("type").as_deref() == Some(EPUB))
        .filter(|tag| {
            tag.attr("rel")
                .is_some_and(|rel| rel.contains("opds-spec.org/acquisition"))
        })
        .filter_map(|tag| tag.attr("href"))
        .collect();
    let best = links
        .iter()
        .find(|link| link.contains(".epub3"))
        .or(links.iter().find(|link| !link.contains("noimages")))
        .or(links.first())?;
    Some(resolve(best))
}

fn resolve(href: &str) -> String {
    match href.strip_prefix('/') {
        Some(rest) => format!("{SITE}/{rest}"),
        None if href.starts_with("http") => href.to_string(),
        None => format!("{SITE}/{href}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog">
          <title>Books: moby dick</title>
          <link rel="self" type="application/atom+xml;profile=opds-catalog" href="/ebooks/search.opds/?query=moby+dick"/>
          <entry>
            <title>Sort Alphabetically</title>
            <link type="application/atom+xml;profile=opds-catalog" rel="subsection" href="/ebooks/search.opds/?query=moby+dick&amp;sort_order=title"/>
          </entry>
          <entry>
            <id>https://www.gutenberg.org/ebooks/2701.opds</id>
            <title>Moby Dick; Or, The Whale</title>
            <content type="text">Herman Melville</content>
            <link type="application/atom+xml;profile=opds-catalog" rel="subsection" href="/ebooks/2701.opds"/>
            <link type="image/png" rel="http://opds-spec.org/image/thumbnail" href="data:image/png;base64,iVBORw0KGgo="/>
          </entry>
          <entry>
            <title>Moby &amp me&#146;s</title>
            <content type="text"/>
            <link type="application/atom+xml;profile=opds-catalog" rel="subsection" href="https://www.gutenberg.org/ebooks/2.opds"/>
          </entry>
        </feed>"#;

    #[test]
    fn reads_the_books_of_a_search() {
        let book = |title: &str, author: &str, page: &str| Book {
            title: title.into(),
            author: author.into(),
            page: page.into(),
        };
        assert_eq!(
            books(ANSWER),
            [
                book(
                    "Moby Dick; Or, The Whale",
                    "Herman Melville",
                    "https://www.gutenberg.org/ebooks/2701.opds"
                ),
                book(
                    "Moby & me’s",
                    "",
                    "https://www.gutenberg.org/ebooks/2.opds"
                ),
            ]
        );
    }

    #[test]
    fn takes_the_epub_with_pictures() {
        let link = |kind: &str, href: &str| {
            format!(r#"<link rel="http://opds-spec.org/acquisition" type="{kind}" href="{href}"/>"#)
        };
        let page = |links: &[String]| format!("<feed><entry><title>A</title>{}</entry></feed>", links.concat());
        let plain = link(EPUB, "/ebooks/1.epub.noimages");
        let old = link(EPUB, "/ebooks/1.epub.images");
        let new = link(EPUB, "https://www.gutenberg.org/ebooks/1.epub3.images");
        let kindle = link("application/x-mobipocket-ebook", "/ebooks/1.kf8.images");
        let best = |links: &[&String]| epub(&page(&links.iter().map(|l| l.to_string()).collect::<Vec<_>>()));
        let at = |name: &str| Some(format!("https://www.gutenberg.org/ebooks/{name}"));
        assert_eq!(best(&[&plain, &old, &kindle, &new]), at("1.epub3.images"));
        assert_eq!(best(&[&plain, &old, &kindle]), at("1.epub.images"));
        assert_eq!(best(&[&kindle, &plain]), at("1.epub.noimages"));
        assert_eq!(best(&[&kindle]), None);
    }

    #[test]
    fn a_download_goes_into_the_library() {
        use std::io::Write;

        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body) in [
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<package><metadata><dc:title>Sea Tales</dc:title><dc:creator>A. Writer</dc:creator></metadata><manifest><item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            ("OEBPS/one.xhtml", "<p>a</p>"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        let epub = zip.finish().unwrap().into_inner();

        let scratch =
            std::env::temp_dir().join(format!("ribbon-check-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let mut app = crate::state::App::blank(scratch.clone());
        app.lib = Some(crate::library::Library::open(&scratch.join("Books")).unwrap());
        app.find = Some(Find::new(None));

        take_in(&mut app, "https://x.test/book.epub".into(), Err("no answer".into()));
        assert_eq!(app.notice.take().as_deref(), Some("no answer"));
        let shown = Book { page: "https://x.test/book.epub".into(), ..Book::default() };
        app.find.as_mut().unwrap().results = Results::Found(vec![shown]);
        for wrong in [Err("no answer".to_string()), Ok(b"<html>".to_vec())] {
            take_in(&mut app, "https://x.test/book.epub".into(), wrong);
            let find = app.find.as_ref().unwrap();
            assert!(find.failed.contains_key("https://x.test/book.epub") && find.added.is_empty());
        }
        assert_eq!(app.notice, None);
        take_in(&mut app, "https://x.test/book.epub".into(), Ok(epub.clone()));
        take_in(&mut app, "https://x.test/the-same.epub".into(), Ok(epub));
        let find = app.find.as_ref().unwrap();
        assert!(find.added.contains("https://x.test/the-same.epub") && !find.failed.contains_key("https://x.test/the-same.epub") && app.notice.is_none());

        let books = app.lib.as_ref().unwrap().db.books().unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(
            (books[0].title.as_str(), books[0].author.as_str()),
            ("Sea Tales", "A. Writer")
        );
        assert!(app.lib.as_ref().unwrap().path_of(&books[0]).exists());
        assert!(
            app.find
                .as_ref()
                .unwrap()
                .added
                .contains("https://x.test/book.epub")
        );
        let own = format!("ribbon-find-{}-", std::process::id());
        let leftovers = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_type().is_ok_and(|t| t.is_file())
                    && e.file_name().to_string_lossy().starts_with(&own)
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn resolves_paths_against_the_site() {
        assert_eq!(
            resolve("/ebooks/1.epub"),
            "https://www.gutenberg.org/ebooks/1.epub"
        );
        assert_eq!(resolve("https://x.test/a.epub"), "https://x.test/a.epub");
        assert_eq!(
            resolve("ebooks/1.epub"),
            "https://www.gutenberg.org/ebooks/1.epub"
        );
    }
}
