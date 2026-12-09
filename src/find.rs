//! Find books: search a public-domain source and put what is found in the library.
//! The source is Project Gutenberg, whose books are in the public domain and need no permission.

use crate::book::html::{self, Token};
use crate::state::{App, Nav};
use crate::theme::{Palette, RADIUS_CONTROL, RADIUS_SHEET, face};
use crate::ui;
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Waker, col, row, text};
use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, Sender, channel};

pub const SOURCE: &str = "Project Gutenberg";
/// The site that answers a search. Its books need no permission to download.
const SITE: &str = "https://www.gutenberg.org";
/// How Ribbon names itself to the site it asks.
const AGENT: &str = "Ribbon/0.1 (ebook reader)";
/// The format Ribbon reads first; a book's plain copy is not what is wanted.
const EPUB: &str = "application/epub+zip";

/// What a source says about one book.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Book {
    pub title: String,
    pub author: String,
    /// Where the EPUB file is.
    pub epub: String,
}

/// Where the search stands.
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
    /// Books whose file is on its way, by where their EPUB is.
    pub getting: BTreeSet<String>,
    /// Books already put in the library, by where their EPUB is.
    pub added: BTreeSet<String>,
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
            send,
            answers,
            waker,
            asks: 0,
        }
    }

    /// Searches for `query` on a thread of its own. A later search wins over an earlier one.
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
        self.getting.clear();
        self.added.clear();
    }

    /// Starts a download on a thread of its own.
    fn fetch(&mut self, book: &Book) {
        let key = book.epub.clone();
        if !self.getting.insert(key.clone()) {
            return;
        }
        let (url, send, waker) = (book.epub.clone(), self.send.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let _ = send.send(Answer::Fetched {
                key,
                result: fetch_bytes(&url),
            });
            if let Some(wake) = waker {
                wake();
            }
        });
    }
}

/// Takes in the answers that have come back. True when one did.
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

/// Writes a downloaded book to a scratch file and puts it in the library.
fn take_in(s: &mut App, key: String, result: Result<Vec<u8>, String>) {
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(e) => return notice(s, e),
    };
    let Some(lib) = &s.lib else { return };
    let shelf = match &s.nav {
        Nav::Shelf(shelf) => shelf.clone(),
        _ => String::new(),
    };
    // A scratch file named only for its format; the library names the book itself.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let scratch = std::env::temp_dir().join(format!("ribbon-find-{stamp}.epub"));
    let added = match std::fs::write(&scratch, &bytes) {
        Ok(()) => lib.add(&scratch, &shelf, s.time()),
        Err(e) => Err(format!("Could not save the download: {e}")),
    };
    let _ = std::fs::remove_file(&scratch);
    match added {
        Ok(_) => {
            if let Some(find) = &mut s.find {
                find.added.insert(key);
            }
            s.refresh();
        }
        Err(e) => notice(s, e),
    }
}

fn notice(s: &mut App, e: String) {
    s.notice = Some(e);
}

pub fn on_key(s: &mut App, event: &KeyEvent) -> bool {
    match event.key {
        Key::Escape => s.find = None,
        Key::Enter => ask(s),
        _ => return false,
    }
    true
}

/// Opens the dialog. A scene searches for nothing.
pub fn open(s: &mut App) {
    if s.demo {
        return;
    }
    s.find = Some(Find::new(s.waker.clone()));
}

/// Runs the search for what is in the field.
pub fn ask(s: &mut App) {
    let Some(find) = &mut s.find else { return };
    let query = find.query.text.trim().to_string();
    if query.is_empty() {
        return;
    }
    find.ask(query);
}

/// Downloads one result into the library.
pub fn download(s: &mut App, epub: &str) {
    let Some(find) = &mut s.find else { return };
    let Results::Found(found) = &find.results else {
        return;
    };
    let Some(book) = found.iter().find(|b| b.epub == epub).cloned() else {
        return;
    };
    find.fetch(&book);
}

/// The dialog over the library: a search field, and what was found.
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
    let search = ui::primary("find-go", "Search").on_press(ask);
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
            .grow(1.0)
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
    // The field is only drawn while the dialog is open.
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
    let key = book.epub.clone();
    let (label, done) = if find.added.contains(&book.epub) {
        ("Added", true)
    } else if find.getting.contains(&book.epub) {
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
    .on_press(move |s: &mut App| download(s, &key));
    let button = if done { button.inert() } else { button };
    row()
        .key(format!("found-{}", book.epub))
        .gap(16.0)
        .center_y()
        .w_full()
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(caption.grow(1.0).min_w(0.0))
        .child(button)
}

/// Asks Project Gutenberg for `query`, reading only what the search list says about each book.
fn search(query: &str) -> Result<Vec<Book>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .into();
    let url = format!(
        "{SITE}/ebooks/search.opds/?query={}",
        crate::fetch::query(query)
    );
    let mut answer = agent
        .get(&url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    let page = answer
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    Ok(books(&page))
}

/// Downloads a book's EPUB file.
fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build()
        .into();
    let mut answer = agent
        .get(url)
        .header("User-Agent", AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    answer.body_mut().read_to_vec().map_err(|e| e.to_string())
}

/// The books in a Project Gutenberg OPDS search page, each with its EPUB download address.
///
/// An entry has a title, the author's name, and links; the EPUB one asks for `EPUB` acquisition.
fn books(page: &str) -> Vec<Book> {
    let mut out = Vec::new();
    let mut current: Option<Book> = None;
    // Which element's text is being read.
    let mut field: Option<&str> = None;
    for token in html::tokens(page) {
        match token {
            Token::Tag(tag) => match (tag.name.as_ref(), tag.close) {
                ("entry", false) => current = Some(Book::default()),
                ("entry", true) => {
                    if let Some(book) = current.take()
                        && !book.epub.is_empty()
                    {
                        out.push(book);
                    }
                }
                ("title", false) if current.is_some() => field = Some("title"),
                ("name", false) if current.is_some() => field = Some("author"),
                ("title" | "name", true) => field = None,
                ("link", false) => {
                    let acquisition = tag
                        .attr("rel")
                        .is_some_and(|rel| rel.contains("opds-spec.org/acquisition"));
                    let epub = tag.attr("type").as_deref() == Some(EPUB);
                    if acquisition
                        && epub
                        && let Some(book) = &mut current
                        && book.epub.is_empty()
                        && let Some(href) = tag.attr("href")
                    {
                        book.epub = resolve(&href);
                    }
                }
                _ => {}
            },
            Token::Text(text) => {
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
        book.title = html::squash(&html_escape::decode_html_entities(&book.title));
        book.author = html::squash(&html_escape::decode_html_entities(&book.author));
    }
    out
}

/// A site path made into a whole address.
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

    #[test]
    fn reads_a_gutenberg_opds_page() {
        let page = r#"<?xml version="1.0" encoding="utf-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom" xmlns:opds="http://opds-spec.org/2010/catalog">
              <title>Search</title>
              <entry>
                <title type="html">Moby Dick; Or, The Whale</title>
                <id>https://www.gutenberg.org/ebooks/2701.opds</id>
                <author><name>Melville, Herman</name></author>
                <link rel="http://opds-spec.org/acquisition" type="application/epub+zip" href="https://www.gutenberg.org/ebooks/2701.epub3.images"/>
                <link rel="http://opds-spec.org/acquisition" type="application/x-mobipocket-ebook" href="https://www.gutenberg.org/ebooks/2701.kindle.images"/>
                <link rel="http://opds-spec.org/image" type="image/jpeg" href="https://www.gutenberg.org/cache/epub/2701/pg2701.cover.medium.jpg"/>
              </entry>
              <entry>
                <title>No downloadable file</title>
                <author><name>Nobody</name></author>
                <link rel="http://opds-spec.org/acquisition" type="application/pdf" href="/ebooks/1.pdf"/>
              </entry>
              <entry>
                <title>Moby &amp; me</title>
                <author><name>A &amp; B</name></author>
                <link rel="http://opds-spec.org/acquisition" type="application/epub+zip" href="/ebooks/2.epub3.images"/>
              </entry>
            </feed>"#;
        let found = books(page);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].title, "Moby Dick; Or, The Whale");
        assert_eq!(found[0].author, "Melville, Herman");
        assert_eq!(
            found[0].epub,
            "https://www.gutenberg.org/ebooks/2701.epub3.images"
        );
        assert_eq!(found[1].title, "Moby & me");
        assert_eq!(found[1].author, "A & B");
        assert_eq!(
            found[1].epub,
            "https://www.gutenberg.org/ebooks/2.epub3.images"
        );
    }

    #[test]
    fn a_download_goes_into_the_library() {
        use std::io::Write;

        // A minimal EPUB, built in memory.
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

        take_in(&mut app, "https://x.test/book.epub".into(), Ok(epub));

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
        // No scratch file is left behind.
        let leftovers = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_type().is_ok_and(|t| t.is_file())
                    && e.file_name().to_string_lossy().starts_with("ribbon-find-")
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
