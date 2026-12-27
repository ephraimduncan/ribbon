use super::books::{BOOKS, NEW_TESTAMENT, Passage};
use super::{Picked, Run, Tab, VERSIONS, WIDTH};
use crate::library::db::{Pen, Stroke, Tint};
use crate::reader::view::{act, bar_rule, float_panel, keep, running_head, stroke_letter, tab, tint_dot};
use crate::reader::{BAR_HEIGHT, Reader};
use crate::state::App;
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face, family, italic, small_caps, tabular, tracked};
use crate::ui;
use rune::{Align, Current, Cursor, Drag, El, Phase, PopupItem, PopupMenu, ScrollSpec, Side, Span, TextHighlight, TextStyle, Tx, col, el, rich, row, text};

const INSET: f32 = 46.0;
const CELL: f32 = 39.0;
const CELL_GAP: f32 = 2.0;

pub fn open(s: &mut App, passage: Passage, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    let Some(picked) = r.picked.take() else { return };
    let keep = (!r.bible.open).then(|| r.depth_of(picked.start));
    let pages = r.look.pages();
    if keep.is_some() {
        r.place = picked.start;
        if pages {
            tx.instant();
        }
    }
    show(s, passage, tx);
    tx.clear_text_selection();
    if let Some((depth, r)) = keep.filter(|_| !pages).zip(s.reader.as_mut()) {
        r.scroll_to(picked.start, depth, tx);
    }
}

pub fn toggle(s: &mut App, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    r.jump = Some(r.place);
    if r.bible.open {
        r.bible.close();
        r.retype();
        return;
    }
    let place = r.bible.place.clone();
    show(s, place, tx);
}

pub fn switch(s: &mut App) {
    act(s, |r, lib, _| {
        r.bible.on = !r.bible.on;
        if !r.bible.on && r.bible.open {
            r.bible.close();
            r.retype();
            r.jump = Some(r.place);
        }
        r.bible.save(&lib.db);
    });
}

pub fn show(s: &mut App, passage: Passage, tx: &mut Tx) {
    let quoted = s.text.as_ref().map(|t| t.quoted(&passage)).unwrap_or_default();
    act(s, |r, lib, _| {
        r.bible.quoted = quoted;
        r.bible.go(&lib.db, passage);
        if r.narrow() {
            r.panel = None;
        }
        r.retype();
        land(r, tx);
    });
}

fn land(r: &Reader, tx: &mut Tx) {
    let first = r.bible.place.verses.first().and_then(|&verse| r.bible.runs().into_iter().find(|run| run.holds(verse)).map(|run| run.first));
    match first {
        Some(first) => tx.scroll_key_to(format!("verse-{first}"), ((r.window.get().1 - BAR_HEIGHT) * 0.3).round()),
        None => tx.scroll_to_instant("verses", 0.0, 0.0),
    }
}

pub fn pane(r: &Reader, p: &Palette) -> El {
    let bible = &r.bible;
    let step = |key: &'static str, forward: bool| {
        let arrow = if forward { ui::forward_arrow(p.label) } else { ui::back_arrow(p.label) };
        let button = icon_button(key, if forward { "Next chapter" } else { "Previous chapter" }, arrow, p);
        match bible.place.beside(forward) {
            Some(to) => button.on_press_tx(move |s: &mut App, tx: &mut Tx| show(s, to.clone(), tx)),
            None => button.opacity(0.35).inert(),
        }
    };
    let place = ui::word("bible-place", &bible.place.chapter_label(), bible.index.is_some(), p).expanded(bible.index.is_some()).gap(4.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let Some(r) = &mut s.reader else { return };
        r.bible.browsed = r.bible.place.book;
        match r.bible.index {
            Some(_) => r.bible.index = None,
            None => list(r, Tab::Book, tx),
        }
    });
    let version = ui::word("bible-version", VERSIONS[bible.version].short, false, p).gap(4.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let Some(r) = &s.reader else { return };
        let menu = VERSIONS.iter().enumerate().fold(PopupMenu::new(), |menu, (i, version)| menu.item(PopupItem::new(version.id, format!("{} · {}", version.short, version.title)).checked(i == r.bible.version)));
        tx.popup_menu(menu, "bible-version", |s: &mut App, picked, tx| {
            let Some(version) = VERSIONS.iter().position(|version| Some(version.id) == picked) else { return };
            act(s, |r, lib, _| {
                r.bible.set_version(&lib.db, version);
                if !r.bible.place.verses.is_empty() {
                    land(r, tx);
                }
            });
        });
    });
    let head = row().key("bible-head").px(12.0).pt(12.0).pb(8.0).gap(2.0).center_y()
        .child(place)
        .child(step("bible-previous", false))
        .child(step("bible-next", true))
        .child(el().grow(1.0))
        .child(version)
        .child(icon_button("bible-close", "Close the Bible", ui::cross(p.label), p).on_press_tx(toggle));
    let verses = col().key("verses").grow(1.0).min_h(0.0).child(chapter(r, p)).scroll(ScrollSpec::default());
    let pane = col().key("bible").w(r.bible_width()).h_full().border_sides([0.0, 0.0, 0.0, 1.0], p.hairline)
        .child(head)
        .child(verses)
        .child(grip(p))
        .children(bible.index.map(|tab| index(r, p, tab)));
    if r.look.pages() { el().h_full().pt(BAR_HEIGHT).child(pane) } else { pane }
}

pub fn icon_button(key: &'static str, label: &'static str, icon: El, p: &Palette) -> El {
    ui::pressable(row().key(key).role("button").label(label).size(28.0, 28.0).center().radius(RADIUS_CONTROL).hover_fill(p.plinth).child(icon))
}

fn grip(p: &Palette) -> El {
    el().key("bible-grip").label("Width of the Bible").pin(Some(-3.0), Some(0.0), None, Some(0.0)).w(5.0).hit().cursor(Cursor::ResizeColumn).hover_fill(p.hover())
        .on_drag(|s: &mut App, drag: &mut Drag, _| act(s, |r, lib, _| {
            let shown = r.bible_width();
            match drag.phase {
                Phase::Down => {
                    if drag.clicks == 2 {
                        r.bible.width = WIDTH;
                    }
                    drag.data = r.bible.width;
                }
                Phase::Move => r.drag_bible(drag.data, drag.dx),
                Phase::Up => {
                    if drag.cancelled() {
                        r.bible.width = drag.data;
                    }
                    r.bible.save(&lib.db);
                }
            }
            if r.bible_width() != shown {
                r.retype();
                r.jump = Some(r.place);
            }
        }))
}

fn chapter(r: &Reader, p: &Palette) -> El {
    let bible = &r.bible;
    let size = (r.look.size * 0.89).round();
    let line = (r.look.line() * 0.89).round();
    let font = family(face(size, 400.0, line), r.family(r.look.font));
    let title = bible.place.chapter_label();
    let name = tracked(family(face((size * 1.9).round(), 500.0, (size * 2.1).round()), r.family(r.look.font)), -0.02);
    let runs = bible.runs();
    let step = |key: &'static str, forward: bool| {
        bible.place.beside(forward).map(|to| {
            let name = if forward { format!("{} ›", to.chapter_label()) } else { format!("‹ {}", to.chapter_label()) };
            ui::word(key, &name, false, p).on_press_tx(move |s: &mut App, tx: &mut Tx| show(s, to.clone(), tx))
        })
    };
    col().key("chapter").w_full().pl(8.0).pr(24.0).pt(16.0).pb(96.0)
        .child(running_head(VERSIONS[bible.version].title, p).ml(INSET))
        .child(text(&title).font(name).color(p.ink).ml(INSET).mt(10.0).mb(28.0))
        .children(runs.is_empty().then(|| text(format!("This version does not have {title}.")).font(italic(size, line)).color(p.label).ml(INSET)))
        .children(runs.iter().map(|run| verse(r, p, run, font)))
        .children(quoted(r, p, &title))
        .child(row().pl(INSET - 10.0).pt(28.0).justify_between().children(step("bible-before", false)).child(el().grow(1.0)).children(step("bible-after", true)))
        .selection_group(true)
        .on_selection_change(|s: &mut App, change, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            let picked = if change.dragging() { None } else { change.selection().and_then(Picked::of) };
            if picked != r.bible.picked {
                r.bible.picked = picked;
            } else if change.dragging() {
                tx.live_only();
            }
        })
}

fn quoted(r: &Reader, p: &Palette, title: &str) -> Option<El> {
    (!r.bible.quoted.is_empty()).then(|| {
        let rows = r.bible.quoted.iter().map(|&(verse, books)| {
            let name = format!("{title}:{verse}");
            let ask = name.clone();
            ui::nav_row(format!("quoted-{verse}"), &name, crate::views::plural(books, "book", "books"), false, p)
                .on_press_tx(move |s: &mut App, tx: &mut Tx| crate::text_search::ask_from_reader(s, ask.clone(), tx))
        });
        col().key("quoted").ml(INSET).mr(-8.0).mt(36.0).pt(18.0).border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
            .child(text(format!("Verses of {title} that your books quote")).font(italic(12.0, 16.0)).color(p.label).ml(8.0).mb(8.0))
            .children(rows)
    })
}

fn verse(r: &Reader, p: &Palette, run: &Run, font: TextStyle) -> El {
    let bible = &r.bible;
    let named = bible.place.verses.iter().any(|&verse| run.holds(verse));
    let number = if run.first == run.last { run.first.to_string() } else { format!("{}–{}", run.first, run.last) };
    let mark = bible.mark_on(run.first..=run.last);
    let all = run.text.len();
    let underline = mark.filter(|mark| mark.1 == Stroke::Underline).map(|(tint, _)| Span::new(0, all).underline(theme::tint(tint).1));
    let words = rich(run.text, underline.into_iter().collect()).font(font).color(p.ink).grow(1.0).min_w(0.0).wrap().selectable(true).selection_color(p.selection()).key("words");
    let words = match mark {
        _ if run.text.is_empty() => text("This version has no text here.").font(italic(font.size, font.line_height)).color(p.label).grow(1.0).min_w(0.0).wrap().key("words"),
        Some((tint, Stroke::Marker)) => words.text_highlights([TextHighlight::new(0..all, theme::tint(tint).0).radius(3.0).pad(2.0).vpad(0.0).color(Palette::day().ink)]),
        Some((tint, Stroke::Strike)) => words.strike(0, all, Some(theme::tint(tint).1)),
        _ => words,
    };
    let figures = tabular(face(12.0, if named { 500.0 } else { 400.0 }, font.line_height - 4.0));
    let cell = row().key(format!("verse-{}", run.first)).w_full().px(8.0).py(2.0).mb((font.size * 0.2).round()).gap(10.0).items_start().radius(RADIUS_CONTROL)
        .child(text(number).font(figures).color(if named { p.ink } else { p.label }).min_w(28.0).mt(4.0).align(Align::End))
        .child(words);
    let cell = if named { cell.fill(p.plinth) } else { cell };
    let menu = bible.picked.as_ref().filter(|picked| picked.last == run.first).map(|_| row().anchored(format!("verse-{}", run.first), Side::Bottom, Align::Center, 2.0).anchored_in("chapter").raise().child(pen_menu(r)));
    cell.children(menu)
}

fn pen_menu(r: &Reader) -> El {
    let (tint, stroke) = r.pen;
    let colours = Tint::ALL.into_iter().map(|t| {
        tint_dot(t, r.pen).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            act(s, |r, lib, _| r.set_pen(lib, (t, stroke)));
            mark(s, Some((t, stroke)), tx);
        })
    });
    let strokes = Stroke::ALL.into_iter().map(|st| stroke_letter(st, r.pen).on_press(move |s: &mut App| act(s, |r, lib, _| r.set_pen(lib, (tint, st)))));
    ui::floating_bar("verse-menu").keeps_text_selection()
        .child(row().key("tints").role("group").px(4.0).children(colours))
        .child(bar_rule())
        .child(row().key("strokes").role("radiogroup").gap(2.0).children(strokes))
        .child(bar_rule())
        .child(ui::bar_item("menu-copy", "Copy").on_press_tx(|s: &mut App, tx: &mut Tx| {
            if let Some(r) = &mut s.reader
                && let Some(quotation) = r.bible.quotation()
            {
                tx.copy(quotation);
                r.bible.picked = None;
            }
            tx.clear_text_selection();
        }))
        .children(r.bible.picked_a_mark().then(|| {
            ui::bar_item("menu-remove", "Remove").on_press_tx(|s: &mut App, tx: &mut Tx| mark(s, None, tx))
        }))
}

fn mark(s: &mut App, pen: Option<Pen>, tx: &mut Tx) {
    keep(s, |r, lib, _| r.mark_verses(lib, pen));
    tx.clear_text_selection();
}

/// Opens a list of the index with its present book, chapter or verse in view.
fn list(r: &mut Reader, tab: Tab, tx: &mut Tx) {
    let bible = &mut r.bible;
    bible.index = Some(tab);
    match tab {
        Tab::Book => tx.scroll_key_to(format!("bible-book-{}", bible.browsed), 120.0),
        Tab::Chapter if bible.browsed == bible.place.book => tx.scroll_key_to(format!("bible-cell-{}", bible.place.chapter), 300.0),
        Tab::Chapter => {}
        Tab::Verse => {
            if let Some(verse) = bible.place.verses.first() {
                tx.scroll_key_to(format!("bible-cell-{verse}"), 300.0);
            }
        }
    }
}

fn index(r: &Reader, p: &Palette, open: Tab) -> El {
    let bible = &r.bible;
    let choice = |key: &'static str, name: &'static str, to: Tab| {
        tab(key, name, open == to, p).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            if let Some(r) = s.reader.as_mut().filter(|_| open != to) {
                list(r, to, tx);
            }
        })
    };
    let tabs = row().key("bible-tabs").role("tablist").padding(2.0).radius(RADIUS_CONTROL).fill(p.track)
        .child(choice("bible-tab-book", "Book", Tab::Book))
        .child(choice("bible-tab-chapter", "Chapter", Tab::Chapter))
        .child(choice("bible-tab-verse", "Verse", Tab::Verse));
    let numbers = |title: &str, cells: Vec<El>| col().w_full().child(part(title, p)).child(row().w_full().flex_wrap().gap(CELL_GAP).children(cells));
    let (list, count) = match open {
        Tab::Book => (books(r, p), None),
        Tab::Chapter => {
            let (book, chapters) = (bible.browsed, BOOKS[bible.browsed].chapters);
            let here = (book == bible.place.book).then_some(bible.place.chapter);
            let cells = (1..=chapters).map(|chapter| {
                cell(chapter, here == Some(chapter), p).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                    if let Some(r) = &mut s.reader {
                        r.bible.index = Some(Tab::Verse);
                    }
                    show(s, Passage::chapter(book, chapter), tx);
                })
            });
            (numbers(BOOKS[book].name, cells.collect()), Some(chapters))
        }
        Tab::Verse => {
            let verses = bible.runs().last().map_or(0, |run| run.last);
            let place = bible.place.clone();
            let cells = (1..=verses).map(|verse| {
                let to = Passage { verses: vec![verse], ..place.clone() };
                cell(verse, place.verses.first() == Some(&verse), p).on_press_tx(move |s: &mut App, tx: &mut Tx| {
                    if let Some(r) = &mut s.reader {
                        r.bible.index = None;
                    }
                    show(s, to.clone(), tx);
                })
            });
            (numbers(&place.chapter_label(), cells.collect()), Some(verses))
        }
    };
    let tallest = (r.window.get().1 - BAR_HEIGHT - 62.0).min(560.0);
    let height = count.map_or(tallest, |count| {
        let rows = f32::from(count.div_ceil(6).max(1));
        (96.0 + rows * 32.0 + (rows - 1.0) * CELL_GAP).min(tallest)
    });
    let panel = col().key("bible-index").absolute(12.0, 46.0).w(6.0 * CELL + 5.0 * CELL_GAP + 24.0).h(height).px(12.0).pt(12.0).gap(12.0).radius(RADIUS_SHEET).continuous_corners().fill(p.panel)
        .child(tabs)
        .child(col().key(format!("bible-places-{open:?}")).w_full().grow(1.0).min_h(0.0).child(list.pb(12.0)).scroll(ScrollSpec::default()))
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            let outside = at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h;
            let head = at.x > -12.0 && (-46.0..0.0).contains(&at.y);
            match s.reader.as_mut().filter(|_| outside && !head) {
                Some(r) => r.bible.index = None,
                None => tx.live_only(),
            }
        });
    float_panel(panel, p)
}

fn books(r: &Reader, p: &Palette) -> El {
    let here = r.bible.place.book;
    let book = |i: usize| {
        let line = ui::focusable(row().key(format!("bible-book-{i}")).role("link")).h(32.0).px(8.0).gap(8.0).center_y().radius(RADIUS_CONTROL).focus_ring(2.0, -2.0, p.ink)
            .child(text(BOOKS[i].name).font(face(13.0, if i == here { 500.0 } else { 400.0 }, 16.0)).color(p.ink))
            .child(ui::leader(p))
            .child(text(BOOKS[i].chapters.to_string()).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                let Some(r) = &mut s.reader else { return };
                r.bible.browsed = i;
                if BOOKS[i].chapters > 1 {
                    return list(r, Tab::Chapter, tx);
                }
                r.bible.index = Some(Tab::Verse);
                show(s, Passage::chapter(i, 1), tx);
            });
        if i == here { line.fill(p.plinth).current(Current::True) } else { line.hover_fill(p.hover()) }
    };
    col().w_full()
        .child(part("Old Testament", p))
        .children((0..NEW_TESTAMENT).map(book))
        .child(part("New Testament", p).pt(16.0))
        .children((NEW_TESTAMENT..BOOKS.len()).map(book))
}

fn part(title: &str, p: &Palette) -> El {
    text(title).font(small_caps(tracked(face(13.0, 500.0, 16.0), 0.06))).color(p.label).px(8.0).pt(4.0).pb(8.0)
}

fn cell(number: u16, here: bool, p: &Palette) -> El {
    let cell = ui::focusable(row().key(format!("bible-cell-{number}")).role("button")).size(CELL, 32.0).center().radius(RADIUS_CONTROL).focus_ring(2.0, -2.0, p.ink)
        .child(text(number.to_string()).font(tabular(face(13.0, if here { 500.0 } else { 400.0 }, 16.0))).color(p.ink));
    if here { cell.fill(p.plinth).current(Current::True) } else { cell.hover_fill(p.hover()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Book, Chapter, html::Block};
    use crate::library::{Library, db::Place};
    use crate::state::Screen;
    use rune::{Env, Runtime};

    fn app(dir: &std::path::Path) -> App {
        let lib = Library::open(dir).unwrap();
        let blocks = (0..100).map(|i| Block { text: format!("Line {i}"), ..Block::default() }).collect();
        let book = Book { chapters: vec![Chapter { title: "One".into(), blocks }], ..Book::default() };
        lib.db.add_book("one.epub", "epub", &book.meta, (1000, book.words()), None, 1_000_000).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        let mut r = Reader::new(&lib, row, book, Place::default(), None);
        r.bible.go(&lib.db, Passage::chapter(0, 1));
        let mut s = App::blank(dir.to_path_buf());
        (s.lib, s.reader, s.screen) = (Some(lib), Some(r), Screen::Reader);
        s
    }

    #[test]
    fn a_drag_keeps_only_a_width_that_shows() {
        let dir = std::env::temp_dir().join(format!("ribbon-bible-width-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut rt = Runtime::new(app(&dir), crate::views::view, (1200.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        let saved = |s: &App| super::super::Bible::new(&s.lib.as_ref().unwrap().db).width;
        let mut drag = |from: f32, dx: f32, cancel: bool| {
            rt.state.reader.as_mut().unwrap().jump = None;
            let x = 1200.0 - from;
            rt.pointer_move(x, 400.0);
            rt.pointer_down(x, 400.0);
            rt.frame(0.1);
            if dx != 0.0 {
                rt.pointer_move(x + dx, 400.0);
                rt.frame(0.1);
            }
            if cancel {
                rt.cancel_pointer();
                rt.frame(0.1);
            }
            rt.pointer_up(x + dx, 400.0);
            rt.frame(1.0);
            let r = rt.state.reader.as_ref().unwrap();
            (r.bible.width, saved(&rt.state), r.jump.is_some())
        };
        assert_eq!(drag(480.0, 0.0, false), (480.0, 480.0, false));
        assert_eq!(drag(480.0, -100.0, true), (480.0, 480.0, true));
        assert_eq!(drag(480.0, -720.0, false), (840.0, 840.0, true));
        assert_eq!(drag(840.0, 340.0, false), (500.0, 500.0, true));

        let r = rt.state.reader.as_mut().unwrap();
        r.drag_bible(1000.0, -20.0);
        assert_eq!(r.bible.width, 1000.0);
        r.drag_bible(1000.0, 20.0);
        assert_eq!(r.bible.width, 820.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_switch_closes_the_bible_only_when_it_goes_off() {
        let dir = std::env::temp_dir().join(format!("ribbon-bible-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = app(&dir);
        let state = |s: &App| s.reader.as_ref().map(|r| (r.bible.on, r.bible.open));
        assert_eq!(state(&s), Some((false, true)));
        switch(&mut s);
        assert_eq!(state(&s), Some((true, true)));
        switch(&mut s);
        assert_eq!(state(&s), Some((false, false)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
