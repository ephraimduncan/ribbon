use super::stats::grouped;
use super::{cover, notice, plural};
use crate::library::db::{BookId, BookRow};
use crate::library::text::{Hit, Progress};
use crate::state::App;
use crate::text_search::{self, Found, TextSearch};
use crate::theme::{Palette, RADIUS_CONTROL, face, italic, tabular, tracked};
use crate::ui;
use rune::{El, GrowthSpec, PopupMenu, ScrollSpec, Span, TextHighlight, Tx, col, el, rich, row, text};
use std::borrow::Cow;
use std::rc::Rc;

const EXAMPLES: [(&str, &str, &str); 7] = [
    ("loyalty father", "loyalty father", "all of the words in one paragraph"),
    ("“touch not mine anointed”", "\"touch not mine anointed\"", "these words in this order"),
    ("anoint*", "anoint*", "words that start with anoint"),
    ("faith -works", "faith -works", "faith, but not works"),
    ("prayer OR fasting", "prayer OR fasting", "one word or the other"),
    ("John 14:12", "John 14:12", "the books that quote this verse"),
    ("Psalm 23", "Psalm 23", "the books that quote this chapter"),
];

const BEST: usize = 3;

pub(super) fn page(s: &App, p: &Palette) -> El {
    let Some(t) = &s.text else {
        return super::library::main("text", 28.0).children(notice(s)).child(words("Ribbon reads the text of the books when the library opens.", p));
    };
    let field = ui::search_field("text", &t.words, "Search the words of every book", 440.0, text_search::words_of).shrink();
    let toolbar = row().key("toolbar").h(32.0).center_y().gap(12.0).window_drag().child(field).child(shelf_choice(t, p));
    let body = match &t.found {
        _ if t.words.text.trim().is_empty() => welcome(s, t, p),
        None => el(),
        Some(found) => results(s, t, found, p),
    };
    let key = format!("text-results-{:?}-{}", t.shelf, t.answered);
    super::library::main("text", 28.0).child(col().gap(12.0).child(toolbar).children(notice(s))).child(col().key(key).px(10.0).mx(-10.0).grow(1.0).min_h(0.0).child(body).scroll(ScrollSpec::default()))
}

fn welcome(s: &App, t: &TextSearch, p: &Palette) -> El {
    let books = s.data.books.len();
    let all = match books {
        0 => "your books".to_string(),
        1 => "your book".to_string(),
        n => format!("all {n} books"),
    };
    let lead = "Ribbon finds each paragraph that has all of your words, in their other forms too: pray also finds prayed and praying. Select a place to open the book there.";
    let italics = ["pray ", "prayed", "praying"].iter().filter_map(|w| lead.find(w).map(|at| Span::new(at, at + w.trim().len()).italic())).collect();
    let examples = col().pt(20.0).children(EXAMPLES.iter().map(|&(shown, ask, what)| suggestion(shown, ask, what, p)));
    let most_quoted = match &t.found {
        Some(Found::MostQuoted(list)) if !list.is_empty() && t.shelf.is_none() => Some(col().key("most-quoted").pt(20.0)
            .child(ui::label("The verses that your books quote most", p).pb(6.0))
            .children(list.iter().map(|(passage, books)| suggestion(&passage.label(), &passage.label(), &plural(*books, "book", "books"), p)))),
        _ => None,
    };
    let words_read: u64 = s.data.books.iter().filter_map(|b| b.words).sum();
    let state = match t.reading() {
        Progress { done, total, .. } if done < total => format!("Ribbon is reading the books: {done} of {total}."),
        Progress { failed, .. } if failed > 0 => format!("Ribbon could not read {failed} of {}. It tries again when you open the library.", plural(books, "book", "books")),
        _ if books == 0 => String::new(),
        _ if words_read < 1_000_000 => format!("Ribbon has read {all}, {} words.", grouped(words_read as i64)),
        _ => format!("Ribbon has read {all}, {:.1} million words.", words_read as f64 / 1e6),
    };
    let state = match &t.found {
        _ if t.is_closed() => format!("Ribbon could not open its index of the words, so it cannot search the books. {}", mend(s, t)),
        Some(Found::Failed(why)) => format!("The index of the words gave an error: {why}. {}", mend(s, t)),
        _ => state,
    };
    col().key("text-welcome").max_w(620.0).pt(36.0).gap(12.0)
        .child(text(format!("Search the words of {all}.")).font(tracked(face(30.0, 400.0, 36.0), -0.015)).color(p.ink).w_full().wrap())
        .child(rich(lead, italics).font(face(15.0, 400.0, 24.0)).color(p.ink).w_full().wrap())
        .child(examples)
        .children(most_quoted)
        .child(text(state).key("text-state").font(tabular(face(12.0, 400.0, 16.0))).color(p.label).pt(28.0).w_full().wrap())
}

fn suggestion(shown: &str, ask: &str, what: &str, p: &Palette) -> El {
    let words = ask.to_string();
    ui::pressable(row().key(format!("example-{ask}")).role("button").label(format!("{shown}: {what}")).h(40.0).px(10.0).ml(-10.0).mr(-10.0).gap(12.0).center_y().radius(RADIUS_CONTROL).hover_fill(p.hover())
        .child(text(shown).font(face(15.0, 400.0, 20.0)).color(p.ink))
        .child(ui::leader(p))
        .child(text(what).font(italic(13.0, 16.0)).color(p.label))
        .on_press(move |s: &mut App| text_search::set_words(s, &words)))
}

const ELSEWHERE: &str = "There are places in other books. Choose “All books” in the menu beside the field to see them.";

fn results(s: &App, t: &TextSearch, found: &Found, p: &Palette) -> El {
    let shelved = |book: BookId| s.book(book).is_some_and(|row| t.shelf.as_deref().is_none_or(|shelf| row.shelf() == shelf));
    let elsewhere = found.books().into_iter().any(|book| s.book(book).is_some());
    let here = if t.shelf.as_deref() == Some("") { "outside the shelves" } else { "on this shelf" };
    let (head, shown): (El, Rc<[BookId]>) = match found {
        Found::Failed(why) => return nothing("Ribbon could not search your books.", &format!("The index of the words gave an error: {why}. {}", mend(s, t)), p),
        Found::Places(books) => {
            let books: Vec<_> = books.iter().filter(|b| shelved(b.book)).collect();
            let places: usize = books.iter().map(|b| b.count).sum();
            if books.is_empty() && elsewhere {
                return nothing(&format!("No paragraph {here} has all of these words."), ELSEWHERE, p);
            }
            if books.is_empty() {
                return nothing("No paragraph has all of these words.", "Try fewer words. Put words in quotation marks only when they must be in that order.", p);
            }
            let head = text(format!("{} in {}", plural(places, "place", "places"), plural(books.len(), "book", "books")));
            (head, books.iter().map(|b| b.book).collect())
        }
        Found::Quotes(passage, books) => {
            let books: Vec<_> = books.iter().filter(|b| shelved(b.book)).collect();
            let label = passage.label();
            if books.is_empty() && elsewhere {
                return nothing(&format!("No book {here} quotes {label}."), ELSEWHERE, p);
            }
            if books.is_empty() {
                return nothing(&format!("No book quotes {label}."), "Ribbon looks for a reference with a chapter and a verse, such as John 14:12, in the text of each book.", p);
            }
            let quotes: usize = books.iter().map(|b| b.cites.len()).sum();
            let line = format!("{label} is quoted {} in {}", plural(quotes, "time", "times"), plural(books.len(), "book", "books"));
            let head = rich(line, vec![Span::new(0, label.len()).color(p.ink)]);
            (head, books.iter().map(|b| b.book).collect())
        }
        Found::MostQuoted(_) => return el(),
    };
    let head = row().key("text-count").h(40.0).pb(20.0).center_y().child(head.font(tabular(face(13.0, 400.0, 20.0))).color(p.label));
    let keys = shown.clone();
    let groups = col()
        .key("text-groups")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(&shown)
        .virtual_rows(shown.len(), 470.0, move |_: &App, i| Cow::Owned(format!("text-{}", keys[i])), move |s: &App, i| found_book(s, shown[i]).unwrap_or_else(el));
    col().w_full().pb(56.0).child(head).child(groups)
}

fn found_book(s: &App, id: BookId) -> Option<El> {
    let (t, book, p) = (s.text.as_ref()?, s.book(id)?, Palette::day());
    match t.found.as_ref()? {
        Found::Places(books) => {
            let b = books.iter().find(|b| b.book == id)?;
            let listed = t.all.get(&id).unwrap_or(&b.hits).len();
            Some(group(s, t, book, listed, (b.count, "place", "places"), &p))
        }
        Found::Quotes(_, books) => {
            let b = books.iter().find(|b| b.book == id)?;
            Some(group(s, t, book, b.cites.len(), (b.cites.len(), "quote", "quotes"), &p))
        }
        Found::MostQuoted(_) | Found::Failed(_) => None,
    }
}

/// Place `i` in the list of one book, with its passage when it is a quotation.
fn place(s: &App, id: BookId, i: usize) -> Option<(&Hit, Option<String>)> {
    let t = s.text.as_ref()?;
    match t.found.as_ref()? {
        Found::Places(books) => {
            let hits = t.all.get(&id).or_else(|| Some(&books.iter().find(|b| b.book == id)?.hits))?;
            Some((hits.get(i)?, None))
        }
        Found::Quotes(_, books) => {
            let c = books.iter().find(|b| b.book == id)?.cites.get(i)?;
            Some((&c.hit, Some(c.passage.label())))
        }
        Found::MostQuoted(_) | Found::Failed(_) => None,
    }
}

fn group(s: &App, t: &TextSearch, book: &BookRow, listed: usize, (count, one, many): (usize, &str, &str), p: &Palette) -> El {
    let about = row().w(296.0).gap(16.0)
        .child(cover(s, book, 56.0, 84.0, false))
        .child(col().max_w(224.0).gap(2.0).pt(2.0)
            .child(text(&book.title).font(face(15.0, 500.0, 20.0)).color(p.ink).max_w(224.0).truncate())
            .child(text(&book.author).font(face(13.0, 400.0, 18.0)).color(p.label).max_w(224.0).truncate())
            .child(text(plural(count, one, many)).font(tabular(face(12.0, 400.0, 18.0))).color(p.label)));
    let id = book.id;
    let open = t.open.contains(&id);
    let more = (count > BEST).then(|| {
        let title = if open { format!("The first {BEST}") } else { format!("All {}, in order", plural(count, one, many)) };
        ui::pressable(row().key(format!("text-more-{id}")).role("button").label(&title).h(28.0).px(10.0).ml(-10.0).center_y().radius(RADIUS_CONTROL).hover_fill(p.plinth).child(ui::label(title, p)))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                text_search::open_book(s, id);
                // A click must not leave the focus here. When this row goes off the screen, Rune gives the focus to a result, and Space opens that book.
                if !tx.by_keys() {
                    tx.blur();
                }
            })
    });
    let places = if open { vec![every_place(id, listed)] } else { (0..BEST).filter_map(|i| place(s, id, i)).map(|(hit, cite)| passage(hit, cite, p)).collect() };
    let passages = col().grow(1.0).min_w(280.0).max_w(600.0).gap(16.0).children(places).children(more);
    row().key(format!("text-{id}")).flex_wrap().gaps(20.0, 40.0).py(28.0).border_sides([1.0, 0.0, 0.0, 0.0], p.hairline).border_layout().child(about).child(passages)
}

fn every_place(id: BookId, listed: usize) -> El {
    col()
        .key("places")
        .w_full()
        .gap(16.0)
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows(
            listed,
            120.0,
            move |s: &App, i| Cow::Owned(place(s, id, i).map_or_else(String::new, |(hit, _)| place_key(hit))),
            move |s: &App, i| place(s, id, i).map_or_else(el, |(hit, cite)| passage(hit, cite, &Palette::day())),
        )
}

fn place_key(hit: &Hit) -> String {
    format!("text-place-{}-{}-{}-{}", hit.book, hit.place.chapter, hit.place.block, hit.place.offset)
}

fn passage(hit: &Hit, cite: Option<String>, p: &Palette) -> El {
    let bands = hit.marks.iter().map(|m| TextHighlight::new(m.clone(), p.band).radius(3.0).pad(2.0).vpad(0.0).color(p.ink));
    let words = rich(&hit.text, Vec::new()).font(face(17.0, 400.0, 27.0)).color(p.ink).w_full().wrap_anywhere().text_highlights(bands);
    let mut meta: Vec<String> = cite.iter().cloned().collect();
    meta.extend([hit.head.clone(), format!("{:.0}%", hit.through * 100.0)].into_iter().filter(|part| !part.is_empty()));
    let line = meta.join(" · ");
    let italic_cite = cite.map(|c| Span::new(0, c.len()).italic()).into_iter().collect();
    let label = format!("{} ({line})", hit.text);
    let hit = hit.clone();
    ui::pressable(col().key(place_key(&hit)).role("link").label(label).gap(8.0).px(10.0).py(8.0).ml(-10.0).mr(-10.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
        .child(words)
        .child(rich(line, italic_cite).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
        .on_press_tx(move |s: &mut App, tx: &mut Tx| text_search::open_place(s, &hit, tx)))
}

fn mend(s: &App, t: &TextSearch) -> String {
    format!("Quit Ribbon and open it again. If the error stays, quit Ribbon, delete {} and open Ribbon again. It then makes the index again from your books.", s.tilde(&t.file))
}

fn nothing(title: &str, more: &str, p: &Palette) -> El {
    col().key("text-nothing").max_w(560.0).pt(8.0).gap(8.0)
        .child(text(title).font(face(20.0, 400.0, 28.0)).color(p.ink).w_full().wrap())
        .child(words(more, p))
}

fn words(s: &str, p: &Palette) -> El {
    text(s).font(face(15.0, 400.0, 24.0)).color(p.label).w_full().wrap()
}

const NO_SHELF: &str = "Not on a shelf";

fn shelf_choice(t: &TextSearch, p: &Palette) -> El {
    let name = match t.shelf.as_deref() {
        None => "All books",
        Some("") => NO_SHELF,
        Some(shelf) => shelf,
    };
    ui::word("text-shelf", name, false, p).gap(6.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let Some(t) = &s.text else { return };
        let shelves = s.data.shelves.iter().map(|shelf| (format!("shelf:{shelf}"), shelf.clone()));
        let options: Vec<(String, String)> = [("all".into(), "All books".into()), ("shelf:".into(), NO_SHELF.into())].into_iter().chain(shelves).collect();
        let chosen = t.shelf.as_ref().map_or("all".into(), |shelf| format!("shelf:{shelf}"));
        tx.popup_menu(PopupMenu::picker(options, &chosen), "text-shelf", |s: &mut App, picked, _| {
            if let (Some(t), Some(picked)) = (&mut s.text, picked) {
                t.shelf = picked.strip_prefix("shelf:").map(str::to_string);
            }
        });
    })
}