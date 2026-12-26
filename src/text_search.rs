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
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

const MOST_QUOTED: usize = 5;

pub enum Found {
    Places(Vec<BookHits>),
    Quotes(Passage, Vec<BookCites>),
    /// The answer to no words: the passages that the most books quote, with the number of books.
    MostQuoted(Vec<(Passage, usize)>),
    Failed(String),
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
    asks: u64,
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

    fn ask(&mut self) {
        self.asks += 1;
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

/// Starts a search when the words change, and takes in the answers of the thread.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(t) = &mut s.text else { return false };
    let mut changed = false;
    let reading = t.reading();
    if t.asks == 0 || t.words.text != t.asked || reading != t.seen {
        if t.words.text != t.asked {
            t.all.clear();
            t.open.clear();
        }
        changed |= reading != t.seen;
        t.seen = reading;
        t.asked = t.words.text.clone();
        t.ask();
        if t.asked.trim().is_empty() {
            t.found = None;
            changed = true;
        }
    }
    while let Ok((ask, found)) = t.answers.try_recv() {
        if ask == t.asks {
            t.found = found;
            hold_scroll(tx);
            t.answered = t.asked.clone();
            changed = true;
        }
    }
    changed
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
    use crate::library::text::{Listed, update};
    use rune::{Env, Runtime};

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
}
