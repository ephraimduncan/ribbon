use crate::actions;
use crate::bible::books::Passage;
use crate::bible::reference;
use crate::hash::FastMap;
use crate::library::db::{BookId, Place};
use crate::library::text::{BookHits, Cite, Hit, Progress, TextIndex};
use crate::reader::{self, Panel, Sought};
use crate::state::{App, Nav};
use rune::{TextEdit, Tx, Waker};
use std::collections::BTreeSet;
use std::path::Path;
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
    /// Books that show each place in the order of the book, not only the best three.
    pub all: FastMap<BookId, Vec<Hit>>,
    pub open: BTreeSet<BookId>,
    pub progress: Arc<Mutex<Progress>>,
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
            let Ok(index) = TextIndex::open(&worker_file) else { return };
            while let Ok(mut ask) = asked.recv() {
                while let Ok(newer) = asked.try_recv() {
                    ask = newer;
                }
                if tell.send((ask.0, find(&index, &ask.1))).is_err() {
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
            all: FastMap::default(),
            open: BTreeSet::new(),
            progress,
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

    pub fn quoted(&self, passage: &Passage) -> Vec<(u16, usize)> {
        self.index.as_ref().and_then(|index| index.quoted(passage.book, passage.chapter).ok()).unwrap_or_default()
    }

    fn ask(&mut self) {
        self.idle = None;
        let _ = self.send.send((self.asks, self.asked.clone()));
    }
}

fn find(index: &TextIndex, words: &str) -> Option<Found> {
    if words.trim().is_empty() {
        return index.most_quoted(MOST_QUOTED).ok().map(Found::MostQuoted);
    }
    if let Some(passage) = reference::whole(words) {
        let mut books: Vec<BookCites> = Vec::new();
        for cite in index.citing(&passage).ok()? {
            match books.last_mut() {
                Some(last) if last.book == cite.hit.book => last.cites.push(cite),
                _ => books.push(BookCites { book: cite.hit.book, cites: vec![cite] }),
            }
        }
        books.sort_by_key(|b| std::cmp::Reverse(b.cites.len()));
        return Some(Found::Quotes(passage, books));
    }
    index.search(words, 3).ok().map(Found::Places)
}

/// Starts a search when the words change or the index has more books, and takes in the answers of the thread.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(t) = &mut s.text else { return false };
    let reading = t.reading();
    let mut changed = reading != t.seen;
    t.seen = reading;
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
    while let Ok((ask, found)) = t.answers.try_recv() {
        if ask == t.asks {
            t.idle = Some(Instant::now());
            t.found = found;
            hold_scroll(tx);
            changed = true;
        }
    }
    changed
}

/// Keeps the scroll position when the list gets other books. Without this, Rune scrolls the page to follow the book at the top of the view.
/// The count is the first line of the page, so it moves only with the scroll position.
pub fn hold_scroll(tx: &mut Tx) {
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

/// Shows each place in one book, in the order of the book, or only the best three again.
pub fn open_book(s: &mut App, book: BookId) {
    let Some(t) = &mut s.text else { return };
    if !t.open.insert(book) {
        t.open.remove(&book);
        t.all.remove(&book);
        return;
    }
    if matches!(t.found, Some(Found::Places(_)))
        && let Some(hits) = t.index.as_ref().and_then(|index| index.hits_in(book, &t.asked).ok())
    {
        t.all.insert(book, hits);
    }
}

/// Opens the book at a place that the search found, with the other places of that book in the search panel.
/// A quotation of a verse also opens the Bible at that verse.
pub fn open_place(s: &mut App, hit: &Hit, tx: &mut Tx) {
    let Some(t) = &s.text else { return };
    let words = t.asked.clone();
    let (places, passage): (Vec<Hit>, Option<Passage>) = match &t.found {
        Some(Found::Quotes(passage, books)) => (books.iter().filter(|b| b.book == hit.book).flat_map(|b| b.cites.iter().map(|c| c.hit.clone())).collect(), Some(passage.clone())),
        _ => (t.index.as_ref().and_then(|index| index.hits_in(hit.book, &words).ok()).unwrap_or_default(), None),
    };
    // A quotation that stands in the block before its reference opens at that block, so that the quotation shows first.
    let at = match &passage {
        Some(_) if hit.marks.is_empty() => Place { block: hit.place.block.saturating_sub(1), offset: 0, ..hit.place },
        _ => hit.place,
    };
    actions::open_at(s, hit.book, at);
    let Some(r) = &mut s.reader else { return };
    r.find = TextEdit::new(words);
    r.found = places.into_iter().map(|h| reader::Found { place: h.place, label: h.head, snippet: h.text, marks: h.marks }).collect();
    r.sought = Some(Sought { place: hit.place, words: hit.found.clone() });
    r.panel = Some(Panel::Search);
    r.retype();
    r.jump = Some(at);
    if let Some(passage) = passage {
        crate::bible::view::show(s, passage, tx);
    }
}

/// Goes from the Bible to the books that quote a verse.
pub fn ask_from_reader(s: &mut App, words: String, tx: &mut Tx) {
    reader::view::close(s, tx);
    s.go(Nav::Text);
    set_words(s, &words);
    tx.focus("text-input", false);
}

#[cfg(test)]
mod tests {
    use super::*;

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
            *self.text().progress.lock().unwrap() = Progress { done, total: 12 };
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
