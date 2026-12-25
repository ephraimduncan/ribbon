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

pub enum Found {
    Places(Vec<BookHits>),
    Quotes(Passage, Vec<BookCites>),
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
    asks: u64,
    send: Sender<(u64, String)>,
    answers: Receiver<(u64, Option<Found>)>,
}

impl TextSearch {
    pub fn start(file: &Path, progress: Arc<Mutex<Progress>>, waker: Option<Waker>) -> TextSearch {
        let (send, asked) = channel::<(u64, String)>();
        let (tell, answers) = channel();
        let worker_file = file.to_path_buf();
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
            index: TextIndex::open(file).ok(),
            asked: String::new(),
            asks: 0,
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

    /// Each place in one book that the search of the library finds, in the order of the book.
    fn places_in(&self, book: BookId, words: &str) -> rusqlite::Result<Vec<reader::Found>> {
        let Some(index) = &self.index else { return Ok(Vec::new()) };
        let hits = match reference::whole(words) {
            Some(passage) => index.citing(&passage)?.into_iter().map(|cite| cite.hit).filter(|hit| hit.book == book).collect(),
            None => index.hits_in(book, words)?,
        };
        Ok(hits.into_iter().map(|h| reader::Found { place: h.place, words: h.found, label: h.head, snippet: h.text, marks: h.marks }).collect())
    }

    fn ask(&mut self) {
        self.asks += 1;
        let _ = self.send.send((self.asks, self.asked.clone()));
    }
}

fn find(index: &TextIndex, words: &str) -> Option<Found> {
    if words.trim().is_empty() {
        return None;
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

/// Starts a search when the words change, and takes in the answers of the thread.
pub fn poll(s: &mut App) -> bool {
    let Some(t) = &mut s.text else { return false };
    let mut changed = false;
    let reading = t.reading();
    if t.words.text != t.asked || reading != t.seen {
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
            changed = true;
        }
    }
    changed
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
    let places = t.places_in(hit.book, &words).unwrap_or_default();
    let passage = match &t.found {
        Some(Found::Quotes(passage, _)) => Some(passage.clone()),
        _ => None,
    };
    // A quotation that stands in the block before its reference opens at that block, so that the quotation shows first.
    let at = match &passage {
        Some(_) if hit.marks.is_empty() => Place { block: hit.place.block.saturating_sub(1), offset: 0, ..hit.place },
        _ => hit.place,
    };
    actions::open_at(s, hit.book, at);
    let Some(r) = &mut s.reader else { return };
    r.find = TextEdit::new(words.clone());
    r.library_words = words.trim().to_string();
    let count = places.len();
    r.show_found(places, count);
    r.sought = Some(Sought { place: hit.place, words: hit.found.clone() });
    r.show_panel(Some(Panel::Search));
    r.jump = Some(at);
    if let Some(passage) = passage {
        crate::bible::view::show(s, passage, tx);
    }
}

/// Searches the open book for the words in its search panel. The words of a library search, and words that the book
/// does not have in that form, get the answer of the library search.
pub fn find_in_book(s: &mut App) {
    let Some(r) = &mut s.reader else { return };
    let from_library = r.find.text.trim() == r.library_words;
    if !from_library {
        r.search();
    }
    if (from_library || r.found.is_empty())
        && let Some(t) = &s.text
    {
        match t.places_in(r.row.id, &r.find.text) {
            Ok(places) => {
                let count = places.len();
                r.show_found(places, count);
            }
            Err(e) => {
                r.found.clear();
                s.notice = Some(format!("Ribbon could not search the text of this book: {e}. Try again."));
            }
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
    set_words(s, &words);
    tx.focus("text-input", false);
}