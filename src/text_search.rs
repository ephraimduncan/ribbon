use crate::actions;
use crate::bible::books::Passage;
use crate::bible::reference;
use crate::hash::FastMap;
use crate::library::db::BookId;
use crate::library::text::{BookHits, Cite, Hit, Progress, TextIndex};
use crate::reader::{self, Panel, Reader, Sought};
use crate::state::{App, Nav};
use rune::{TextEdit, Tx, Waker};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MOST_QUOTED: usize = 5;

/// The time from an answer to the next search for the same words, while the index gets more books.
const SEARCH_REST: Duration = Duration::from_secs(1);

pub enum Found {
    Places(Vec<BookHits>),
    Quotes(Passage, Vec<BookCites>),
    /// The answer to no words: the passages that the most books quote, with the number of books.
    MostQuoted(Vec<(Passage, usize)>),
    Failed(String),
}

impl Found {
    pub fn books(&self) -> Vec<BookId> {
        match self {
            Found::Places(books) => books.iter().map(|b| b.book).collect(),
            Found::Quotes(_, books) => books.iter().map(|b| b.book).collect(),
            Found::MostQuoted(_) | Found::Failed(_) => Vec::new(),
        }
    }
}

pub struct BookCites {
    pub book: BookId,
    pub cites: Vec<Cite>,
}

/// The search of the text of every book. A thread of its own runs each search, so that typing never waits for it.
pub struct TextSearch {
    pub words: TextEdit,
    pub shelf: Option<String>,
    pub found: Option<Found>,
    /// The words that `found` answers.
    pub answered: String,
    /// Books that show each place in the order of the book, not only the best three.
    pub all: FastMap<BookId, Vec<Hit>>,
    pub open: BTreeSet<BookId>,
    pub progress: Arc<Mutex<Progress>>,
    pub file: PathBuf,
    seen: Progress,
    index: Option<TextIndex>,
    asked: String,
    /// The number of times that the words changed. An answer to a lower number is an answer to old words.
    asks: u64,
    /// The time of the last answer, or `None` while a search runs.
    idle: Option<Instant>,
    send: Sender<(u64, String)>,
    answers: Receiver<(u64, Option<Found>)>,
}

impl TextSearch {
    pub fn start(file: &Path, progress: Arc<Mutex<Progress>>, waker: Option<Waker>) -> TextSearch {
        let (send, asked) = channel::<(u64, String)>();
        let (tell, answers) = channel();
        let worker_file = file.to_path_buf();
        // A new index file is made here first, because two threads that make it at the same time can lock each other out.
        let index = TextIndex::open(file).ok();
        std::thread::spawn(move || {
            let mut index = TextIndex::open(&worker_file);
            while let Ok(mut ask) = asked.recv() {
                while let Ok(newer) = asked.try_recv() {
                    ask = newer;
                }
                if index.is_err() {
                    index = TextIndex::open(&worker_file);
                }
                let found = match &index {
                    Ok(index) => find(index, &ask.1).map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                if tell.send((ask.0, found.unwrap_or_else(|e| Some(Found::Failed(e))))).is_err() {
                    return;
                }
                if let Some(wake) = &waker {
                    wake();
                }
            }
        });
        TextSearch {
            words: TextEdit::new(""),
            shelf: None,
            found: None,
            answered: String::new(),
            all: FastMap::default(),
            open: BTreeSet::new(),
            progress,
            file: file.to_path_buf(),
            seen: Progress::default(),
            index,
            asked: String::new(),
            asks: 0,
            idle: None,
            send,
            answers,
        }
    }

    pub fn reading(&self) -> Progress {
        self.progress.lock().map_or(Progress::default(), |progress| *progress)
    }

    pub fn is_closed(&self) -> bool {
        self.index.is_none()
    }

    pub fn quoted(&self, passage: &Passage) -> Vec<(u16, usize)> {
        self.index.as_ref().and_then(|index| index.quoted(passage.book, passage.chapter).ok()).unwrap_or_default()
    }

    /// Each place in one book that the search of the library finds, in the order of the book. `None` if the index cannot be read.
    fn places_in(&self, book: BookId, words: &str) -> Option<Vec<Hit>> {
        let index = self.index.as_ref()?;
        match reference::whole(words) {
            Some(passage) => Some(index.citing(&passage).ok()?.into_iter().map(|cite| cite.hit).filter(|hit| hit.book == book).collect()),
            None => index.hits_in(book, words).ok(),
        }
    }

    fn ask(&mut self) {
        self.idle = None;
        let _ = self.send.send((self.asks, self.asked.clone()));
    }
}

fn find(index: &TextIndex, words: &str) -> rusqlite::Result<Option<Found>> {
    if words.trim().is_empty() {
        return index.most_quoted(MOST_QUOTED).map(|list| Some(Found::MostQuoted(list)));
    }
    if let Some(passage) = reference::whole(words) {
        let mut books: Vec<BookCites> = Vec::new();
        for cite in index.citing(&passage)? {
            match books.last_mut() {
                Some(last) if last.book == cite.hit.book => last.cites.push(cite),
                _ => books.push(BookCites { book: cite.hit.book, cites: vec![cite] }),
            }
        }
        books.sort_by_key(|b| std::cmp::Reverse(b.cites.len()));
        return Ok(Some(Found::Quotes(passage, books)));
    }
    index.search(words, 3).map(|books| Some(Found::Places(books)))
}

/// Starts a search when the words change or the index has more books, and takes in the answers of the thread.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(t) = &mut s.text else { return false };
    let reading = t.reading();
    let mut changed = reading != t.seen;
    t.seen = reading;
    if changed && let Some(r) = s.reader.as_mut().filter(|r| r.bible.open) {
        r.bible.quoted = t.quoted(&r.bible.place);
    }
    if t.asks == 0 || t.words.text != t.asked {
        t.all.clear();
        t.open.clear();
        t.asked = t.words.text.clone();
        t.asks += 1;
        t.ask();
        if t.asked.trim().is_empty() {
            t.found = None;
            changed = true;
        }
    } else if changed && (reading.done >= reading.total || t.idle.is_some_and(|at| at.elapsed() >= SEARCH_REST)) {
        // The last progress always starts a search, because no later one can complete the answer.
        t.ask();
    }
    let mut answered = false;
    while let Ok((ask, found)) = t.answers.try_recv() {
        if ask == t.asks {
            t.idle = Some(Instant::now());
            t.found = found;
            hold_scroll(tx);
            t.answered = t.asked.clone();
            answered = true;
        }
    }
    if answered {
        // The index can have other text now, so each open book gets its list again.
        t.all.clear();
        let books = t.found.as_ref().map_or(Vec::new(), Found::books);
        for book in std::mem::take(&mut t.open).into_iter().filter(|book| books.contains(book)) {
            open_book(s, book);
        }
    }
    changed || answered
}

/// Keeps the scroll position when the list gets other books. Without this, Rune scrolls the page to follow the book at the top of the view.
/// The count is the first line of the page, so it moves only with the scroll position.
fn hold_scroll(tx: &mut Tx) {
    tx.keep_on_screen("text-count");
}

pub fn words_of(s: &mut App) -> &mut TextEdit {
    match &mut s.text {
        Some(t) => &mut t.words,
        None => &mut s.search,
    }
}

pub fn set_words(s: &mut App, words: &str) {
    if let Some(t) = &mut s.text {
        t.words = TextEdit::new(words);
    }
}

const NO_PLACES: &str = "Ribbon could not read all the places in this book. Quit Ribbon and open it again.";

/// Shows each place in one book, in the order of the book, or only the best three again.
pub fn open_book(s: &mut App, book: BookId) {
    let Some(t) = &mut s.text else { return };
    if t.open.remove(&book) {
        t.all.remove(&book);
        return;
    }
    if matches!(t.found, Some(Found::Places(_))) {
        let Some(hits) = t.places_in(book, &t.asked) else {
            s.notice = Some(NO_PLACES.into());
            return;
        };
        t.all.insert(book, hits);
    }
    t.open.insert(book);
}

/// Opens the book at a place that the search found, with the other places of that book in the search panel.
/// A quotation of a verse also opens the Bible at that verse.
pub fn open_place(s: &mut App, hit: &Hit, tx: &mut Tx) {
    let Some(t) = &s.text else { return };
    let words = t.asked.clone();
    let places = t.places_in(hit.book, &words).unwrap_or_else(|| {
        s.notice = Some(NO_PLACES.into());
        vec![hit.clone()]
    });
    let passage = match &t.found {
        Some(Found::Quotes(passage, _)) => Some(passage.clone()),
        _ => None,
    };
    actions::open_at(s, hit.book, hit.opens);
    let Some(r) = &mut s.reader else { return };
    r.find = TextEdit::new(words.clone());
    r.library_words = words.trim().to_string();
    list(r, places);
    r.sought = Some(Sought { place: hit.place, words: hit.found.clone() });
    r.show_panel(Some(Panel::Search));
    r.jump = Some(hit.opens);
    if let Some(passage) = passage {
        crate::bible::view::show(s, passage, tx);
    }
}

fn list(r: &mut Reader, places: Vec<Hit>) {
    let count = places.len();
    r.show_found(places.into_iter().map(|h| reader::Found { place: h.place, opens: h.opens, words: h.found, label: h.head, snippet: h.text, marks: h.marks }).collect(), count);
}

/// Searches the open book for the words in its search panel. The words of a library search, and words that the book
/// does not have in that form, get the answer of the library search.
pub fn find_in_book(s: &mut App) {
    let Some(r) = &mut s.reader else { return };
    let from_library = r.find.text.trim() == r.library_words;
    if from_library {
        r.found.clear();
    } else {
        r.search();
    }
    if (from_library || r.found.is_empty())
        && let Some(t) = s.text.as_ref().filter(|t| !t.is_closed())
    {
        match t.places_in(r.row.id, &r.find.text) {
            Some(places) => list(r, places),
            None => s.notice = Some(NO_PLACES.into()),
        }
    }
    // The index does not have a book that it reads again at this time.
    if from_library && r.found.is_empty() {
        r.search();
    }
}

/// Goes from the Bible to the books that quote a verse.
pub fn ask_from_reader(s: &mut App, words: String, tx: &mut Tx) {
    reader::view::close(s, tx);
    if s.reader.is_some() {
        return;
    }
    s.go(Nav::Text);
    if let Some(t) = &mut s.text {
        t.shelf = None;
    }
    set_words(s, &words);
    tx.focus("text-input", false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Block, Book, Chapter};
    use crate::library::Library;
    use crate::library::text::{Listed, update};
    use crate::reader::Reader;
    use rune::{Env, Runtime};

    #[test]
    fn the_open_bible_follows_the_index() {
        let home = std::env::temp_dir().join(format!("ribbon-quoted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let lib = Library::open(&home).unwrap();
        let book = Book { chapters: vec![Chapter { title: "One".into(), blocks: vec![Block { text: "Read John 3:16.".into(), ..Block::default() }] }], ..Book::default() };
        let id = lib.db.add_book("a.fb2", "fb2", &book.meta, (1, 1), None, 1).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        let file = home.join("search.db");
        let index = TextIndex::open(&file).unwrap();
        let progress = Arc::new(Mutex::new(Progress::default()));
        let mut app = App::blank(home.clone());
        app.text = Some(TextSearch::start(&file, progress.clone(), None));
        let mut reader = Reader::new(&lib, row, book.clone(), Default::default(), None);
        reader.bible.open = true;
        reader.bible.place = reference::whole("John 3").unwrap();
        app.reader = Some(reader);

        index.add(&Listed { id, path: "a.fb2".into(), size: 1 }, &book).unwrap();
        poll(&mut app, &mut Tx::default());
        assert!(app.reader.as_ref().unwrap().bible.quoted.is_empty());
        progress.lock().unwrap().runs = 1;
        assert!(poll(&mut app, &mut Tx::default()));
        assert_eq!(app.reader.as_ref().unwrap().bible.quoted, [(16, 1)]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_open_list_follows_the_index() {
        let home = std::env::temp_dir().join(format!("ribbon-open-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let file = home.join("search.db");
        let index = TextIndex::open(&file).unwrap();
        let put = |text: &str| {
            let block = Block { text: text.into(), ..Block::default() };
            let book = Book { chapters: vec![Chapter { title: "One".into(), blocks: vec![block; 5] }], ..Book::default() };
            index.add(&Listed { id: 1, path: "a.fb2".into(), size: 1 }, &book).unwrap();
        };
        let progress = Arc::new(Mutex::new(Progress::default()));
        let mut app = App::blank(home.clone());
        app.text = Some(TextSearch::start(&file, progress.clone(), None));
        set_words(&mut app, "faith");
        let end_of_run = |app: &mut App| {
            app.text.as_mut().unwrap().found = None;
            progress.lock().unwrap().runs += 1;
            let start = std::time::Instant::now();
            while app.text.as_ref().unwrap().found.is_none() {
                assert!(start.elapsed().as_secs() < 10);
                poll(app, &mut Tx::default());
                std::thread::yield_now();
            }
        };
        let list = |app: &App| app.text.as_ref().unwrap().all.get(&1).map(|hits| hits.iter().map(|hit| hit.text.clone()).collect::<Vec<_>>());

        put("Old faith.");
        end_of_run(&mut app);
        open_book(&mut app, 1);
        assert_eq!(list(&app).unwrap(), ["Old faith."; 5]);
        put("New faith.");
        end_of_run(&mut app);
        assert_eq!(list(&app).unwrap(), ["New faith."; 5]);

        index.forget(1).unwrap();
        end_of_run(&mut app);
        put("Other faith.");
        end_of_run(&mut app);
        assert!(list(&app).is_none() && app.text.as_ref().unwrap().open.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn other_words_start_at_the_top_and_new_books_do_not_move_the_page() {
        let folder = std::env::temp_dir().join(format!("ribbon-text-top-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut app = App::blank(folder.clone());
        app.demo = true;
        app.create_library();
        for n in 0..20 {
            let text = format!("<FictionBook><description><title-info><book-title>{n}</book-title></title-info></description><body><section><p>The sea.</p><p>The whale.</p></section></body></FictionBook>");
            std::fs::write(app.location.join(format!("{n}.fb2")), text).unwrap();
        }
        app.lib.as_ref().unwrap().sync(10).unwrap();
        app.refresh();
        let (file, root) = (folder.join("search.db"), app.location.clone());
        let books: Vec<Listed> = app.data.books.iter().map(|b| Listed { id: b.id, path: b.path.clone(), size: b.size }).collect();
        let index = TextIndex::open(&file).unwrap();
        update(&index, &root, &books[10..], &|_| {}).unwrap();
        let progress: Arc<Mutex<Progress>> = Arc::default();
        app.text = Some(TextSearch::start(&file, progress.clone(), None));
        app.go(Nav::Text);
        let mut rt = Runtime::new(app, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        let mut search = |words: &str, books: usize| {
            rt.update(|s, _| set_words(s, words));
            loop {
                rt.update(|s, tx| {
                    poll(s, tx);
                });
                if rt.state.text.as_ref().is_some_and(|t| t.answered == words && matches!(&t.found, Some(Found::Places(found)) if found.len() == books)) {
                    break;
                }
                std::thread::yield_now();
            }
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            let shown = rt.find("text-count").map(|at| at.1);
            rt.wheel(900.0, 500.0, -300.0);
            rt.frame(0.0);
            (shown, rt.find("text-count").map(|at| at.1))
        };
        assert_eq!(search("sea", 10), (Some(100.0), Some(-200.0)));
        update(&index, &root, &books, &|_| {}).unwrap();
        progress.lock().unwrap().done = 20;
        assert_eq!(search("sea", 20).0, Some(-200.0));
        assert_eq!(search("whale", 20).0, Some(100.0));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_book_with_many_places_builds_only_the_places_near_the_screen() {
        let folder = std::env::temp_dir().join(format!("ribbon-many-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut app = App::blank(folder.clone());
        app.demo = true;
        app.create_library();
        let lines: String = (0..500).map(|n| format!("<p>The sea {n}.</p>")).collect();
        std::fs::write(app.location.join("a.fb2"), format!("<FictionBook><body><section>{lines}</section></body></FictionBook>")).unwrap();
        app.lib.as_ref().unwrap().sync(10).unwrap();
        app.refresh();
        let book = app.data.books[0].clone();
        let file = folder.join("search.db");
        update(&TextIndex::open(&file).unwrap(), &app.location, &[Listed { id: book.id, path: book.path, size: book.size }], &|_| {}).unwrap();
        app.text = Some(TextSearch::start(&file, Arc::default(), None));
        app.go(Nav::Text);
        set_words(&mut app, "sea");
        while app.text.as_ref().unwrap().answered != "sea" {
            poll(&mut app, &mut Tx::default());
            std::thread::yield_now();
        }
        open_book(&mut app, book.id);
        let last = app.text.as_ref().unwrap().all[&book.id][499].place;
        let mut rt = Runtime::new(app, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let built = |rt: &Runtime<App>| rt.elements().iter().filter(|e| e.role == "link" && e.key.as_ref().is_some_and(|key| key.starts_with("text-place-"))).count();
        assert!((3..50).contains(&built(&rt)));
        for _ in 0..5 {
            rt.wheel(900.0, 500.0, -1e6);
            rt.frame(0.1);
        }
        assert!((3..50).contains(&built(&rt)));
        assert!(rt.find(&format!("text-more-{}", book.id)).is_some_and(|at| at.1 < 900.0));
        let (x, y) = rt.find(&format!("text-place-{}-{}-{}-{}", book.id, last.chapter, last.block, last.offset)).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert_eq!(rt.state.reader.as_ref().unwrap().sought.as_ref().unwrap().place, last);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_index_that_does_not_open_answers_with_the_error() {
        let folder = std::env::temp_dir().join(format!("ribbon-text-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("search.db");
        std::fs::write(&file, "not a database, but long enough to look at".repeat(20)).unwrap();
        let mut t = TextSearch::start(&file, Arc::default(), None);
        assert!(t.is_closed());
        let mut answer = |words: &str| {
            t.asked = words.into();
            t.ask();
            t.answers.recv().unwrap().1
        };
        assert!(matches!(answer("sea"), Some(Found::Failed(_))));
        std::fs::remove_file(&file).unwrap();
        assert!(matches!(answer("sea"), Some(Found::Places(books)) if books.is_empty()), "a new file works without a new start");
        TextIndex::open(&file).unwrap();
        rusqlite::Connection::open(&file).unwrap().execute_batch("DROP TABLE blocks").unwrap();
        assert!(matches!(answer("sea"), Some(Found::Failed(_))));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A search whose thread is the test, so that the test selects when each answer comes.
    struct Stage {
        app: App,
        asked: Receiver<(u64, String)>,
        tell: Sender<(u64, Option<Found>)>,
    }

    impl Stage {
        fn new(name: &str) -> Stage {
            let home = scratch(name);
            let mut t = TextSearch::start(&home.join("search.db"), Arc::default(), None);
            let ((send, asked), (tell, answers)) = (channel(), channel());
            (t.send, t.answers) = (send, answers);
            let mut app = App::blank(home);
            app.text = Some(t);
            Stage { app, asked, tell }
        }

        fn text(&mut self) -> &mut TextSearch {
            self.app.text.as_mut().unwrap()
        }

        /// The number of each search that starts.
        fn poll(&mut self) -> Vec<u64> {
            poll(&mut self.app, &mut Tx::default());
            self.asked.try_iter().map(|(ask, _)| ask).collect()
        }

        fn type_words(&mut self, words: &str) -> Vec<u64> {
            set_words(&mut self.app, words);
            self.poll()
        }

        fn read(&mut self, done: usize) -> Vec<u64> {
            *self.text().progress.lock().unwrap() = Progress { done, total: 12, ..Progress::default() };
            self.poll()
        }

        /// The books on the page after an answer with this book comes.
        fn answer(&mut self, ask: u64, book: BookId) -> Vec<BookId> {
            self.tell.send((ask, Some(Found::Places(vec![BookHits { book, count: 1, hits: Vec::new() }])))).unwrap();
            self.poll();
            match &self.text().found {
                Some(Found::Places(books)) => books.iter().map(|b| b.book).collect(),
                _ => Vec::new(),
            }
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ribbon-text-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn an_answer_shows_after_the_index_gets_more_books_but_not_after_the_words_change() {
        let mut stage = Stage::new("late");
        let sea = stage.type_words("sea")[0];
        assert!(stage.read(4).is_empty(), "one search at a time");
        assert_eq!(stage.answer(sea, 1), [1]);
        let whale = stage.type_words("whale")[0];
        assert_eq!(stage.answer(sea, 2), [1]);
        assert_eq!(stage.answer(whale, 3), [3]);
    }

    #[test]
    fn the_end_of_each_run_starts_a_search_at_once_and_other_progress_waits() {
        let mut stage = Stage::new("rest");
        let sea = stage.type_words("sea")[0];
        assert_eq!(stage.read(12), [sea], "the first search does not have the last books");
        stage.answer(sea, 1);
        assert!(stage.read(0).is_empty());
        assert_eq!(stage.read(12), [sea], "a short run ends with the same progress as the run before it");
        stage.answer(sea, 1);
        assert!(stage.read(4).is_empty());
        stage.text().idle = Instant::now().checked_sub(SEARCH_REST);
        assert_eq!(stage.read(8), [sea]);
    }

    #[test]
    fn the_first_start_with_a_library_can_search() {
        let home = scratch("first");
        for n in 0..40 {
            let mut t = TextSearch::start(&home.join(format!("{n}.db")), Arc::default(), None);
            t.ask();
            assert!(t.answers.recv().is_ok(), "start {n} has no search thread");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
