//! The Bible on screen: the pane beside the book, and the panel that goes to another place.

use super::books::{BOOKS, NEW_TESTAMENT, Passage};
use super::{Picked, Run, Tab, VERSIONS, WIDTH};
use crate::library::db::{Stroke, Tint};
use crate::reader::view::{act, bar_rule, block_key, float_panel, running_head, stroke_letter, tab, tint_dot};
use crate::reader::{BAR_HEIGHT, Reader};
use crate::state::App;
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face, family, italic, small_caps, tabular, tracked};
use crate::ui;
use rune::{Align, Cursor, Drag, El, Phase, PopupItem, PopupMenu, ScrollSpec, Span, TextHighlight, TextStyle, Tx, col, el, rich, row, text};

/// Where the words of a verse start, from the left edge of the list: past the number.
const INSET: f32 = 46.0;
/// The panel that goes to another place has six numbers to a row.
const CELL: f32 = 39.0;
const CELL_GAP: f32 = 2.0;

/// Opens the Bible at the reference that the reader selected in the book.
pub fn open(s: &mut App, passage: Passage, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    let Some(picked) = r.picked.take() else { return };
    // The Bible takes room from the book, so the text of the book moves. The selected words
    // stay as far down the window as they were.
    let keep = (!r.bible.open).then(|| r.depth_of(picked.start));
    let pages = r.look.pages();
    if pages && keep.is_some() {
        r.place = picked.start;
        tx.instant();
    }
    show(s, passage, tx);
    tx.clear_text_selection();
    if let Some(depth) = keep.filter(|_| !pages) {
        tx.scroll_key_to(block_key("", picked.start.chapter, picked.start.block), depth);
    }
}

/// Opens the Bible where it last was, or shuts it. The first block on screen keeps its
/// place while the column of the book changes.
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

/// Turns the Bible on or off in the reader.
pub fn switch(s: &mut App) {
    act(s, |r, lib, _| {
        r.bible.on = !r.bible.on;
        if r.bible.open {
            r.bible.close();
            r.retype();
            r.jump = Some(r.place);
        }
        r.bible.save(&lib.db);
    });
}

fn show(s: &mut App, passage: Passage, tx: &mut Tx) {
    act(s, |r, lib, _| {
        r.bible.go(&lib.db, passage);
        r.retype();
        land(r, tx);
    });
}

/// Brings the verse of the passage into view, or the top of a chapter that names no verse.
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
    let place = ui::word("bible-place", &bible.place.chapter_label(), bible.index.is_some(), p).gap(4.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let Some(r) = &mut s.reader else { return };
        r.bible.browsed = r.bible.place.book;
        r.bible.index = if r.bible.index.is_some() { None } else { Some(Tab::Book) };
        tx.scroll_key_to(format!("bible-book-{}", r.bible.browsed), 120.0);
    });
    let version = ui::word("bible-version", VERSIONS[bible.version].short, false, p).gap(4.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let Some(r) = &s.reader else { return };
        let menu = VERSIONS.iter().enumerate().fold(PopupMenu::new(), |menu, (i, version)| menu.item(PopupItem::new(version.id, format!("{} · {}", version.short, version.title)).checked(i == r.bible.version)));
        tx.popup_menu(menu, "bible-version", |s: &mut App, picked, tx| {
            let Some(version) = VERSIONS.iter().position(|version| Some(version.id) == picked) else { return };
            act(s, |r, lib, _| {
                r.bible.set_version(&lib.db, version);
                // The verse the reader came for stays in view in the text of the new version.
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

fn icon_button(key: &'static str, label: &'static str, icon: El, p: &Palette) -> El {
    ui::pressable(row().key(key).role("button").label(label).size(28.0, 28.0).center().radius(RADIUS_CONTROL).hover_fill(p.plinth).child(icon))
}

/// The edge of the Bible. A drag on it sets the width, and a double press gives the first
/// width again.
fn grip(p: &Palette) -> El {
    el().key("bible-grip").label("Width of the Bible").pin(Some(-3.0), Some(0.0), None, Some(0.0)).w(5.0).hit().cursor(Cursor::ResizeColumn).hover_fill(p.hover())
        .on_drag(|s: &mut App, drag: &mut Drag, _| {
            if drag.phase == Phase::Up {
                return act(s, |r, lib, _| r.bible.save(&lib.db));
            }
            let Some(r) = &mut s.reader else { return };
            if drag.phase == Phase::Down {
                if drag.clicks == 2 {
                    r.bible.width = WIDTH;
                }
                drag.data = r.bible_width();
            } else {
                r.bible.width = drag.data - drag.dx;
            }
            r.retype();
            r.jump = Some(r.place);
        })
}

/// The chapter on screen: the name of the version, the name of the chapter, and the verses.
fn chapter(r: &Reader, p: &Palette) -> El {
    let bible = &r.bible;
    // The column is narrower than the book's, so the type is a size smaller.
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
        .child(row().pl(INSET - 10.0).pt(28.0).justify_between().children(step("bible-before", false)).child(el().grow(1.0)).children(step("bible-after", true)))
        .selection_group(true)
        .on_selection_change(|s: &mut App, change, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            // The menu appears on release, not during the drag.
            let picked = if change.dragging() { None } else { change.selection().and_then(Picked::of) };
            if picked != r.bible.picked {
                r.bible.picked = picked;
            } else if change.dragging() {
                tx.live_only();
            }
        })
}

/// A verse: its number, and its words with the mark the reader put on them. The verse that
/// a reference names stands on a plinth.
fn verse(r: &Reader, p: &Palette, run: &Run, font: TextStyle) -> El {
    let bible = &r.bible;
    let named = bible.place.verses.iter().any(|&verse| run.holds(verse));
    let number = if run.first == run.last { run.first.to_string() } else { format!("{}–{}", run.first, run.last) };
    let mark = bible.mark_on(run.first);
    let all = run.text.len();
    let underline = mark.filter(|mark| mark.1 == Stroke::Underline).map(|(tint, _)| Span::new(0, all).underline(theme::tint(tint).1));
    let words = rich(run.text, underline.into_iter().collect()).font(font).color(p.ink).grow(1.0).min_w(0.0).wrap().selectable(true).selection_color(p.selection()).key("words");
    let words = match mark {
        // The ink over a band is the day's, so that the words stay dark on a dark page.
        Some((tint, Stroke::Marker)) => words.text_highlights([TextHighlight::new(0..all, theme::tint(tint).0).radius(3.0).pad(2.0).vpad(0.0).color(Palette::day().ink)]),
        Some((tint, Stroke::Strike)) => words.strike(0, all, Some(theme::tint(tint).1)),
        _ => words,
    };
    // The number is smaller than the words. A shorter line that starts lower puts it on their first line.
    let figures = tabular(face(12.0, if named { 500.0 } else { 400.0 }, font.line_height - 4.0));
    let cell = row().key(format!("verse-{}", run.first)).w_full().px(8.0).py(2.0).mb((font.size * 0.2).round()).gap(10.0).items_start().radius(RADIUS_CONTROL)
        .child(text(number).font(figures).color(if named { p.ink } else { p.label }).min_w(28.0).mt(4.0).align(Align::End))
        .child(words);
    let cell = if named { cell.fill(p.plinth) } else { cell };
    // The menu is under the last of the selected verses.
    let menu = bible.picked.as_ref().filter(|picked| picked.last == run.first).map(|_| row().pin(Some(0.0), None, Some(0.0), Some(-36.0)).justify_center().raise().child(pen_menu(r)));
    cell.children(menu)
}

/// The menu over selected verses: a colour marks them, and the stroke is the pen's.
fn pen_menu(r: &Reader) -> El {
    let (tint, stroke) = r.pen;
    let colours = Tint::ALL.into_iter().map(|t| {
        tint_dot(t, r.pen).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            act(s, |r, lib, _| {
                r.set_pen(lib, (t, stroke));
                r.bible.mark(&lib.db, Some((t, stroke)));
            });
            tx.clear_text_selection();
        })
    });
    let strokes = Stroke::ALL.into_iter().map(|st| stroke_letter(st, r.pen).on_press(move |s: &mut App| act(s, |r, lib, _| r.set_pen(lib, (tint, st)))));
    ui::floating_bar("verse-menu").keeps_text_selection()
        .child(row().key("tints").role("group").px(4.0).children(colours))
        .child(bar_rule())
        .child(row().key("strokes").role("radiogroup").gap(2.0).children(strokes))
        .child(bar_rule())
        .child(ui::bar_item("menu-copy", "Copy").on_press_tx(|s: &mut App, tx: &mut Tx| {
            if let Some(picked) = s.reader.as_mut().and_then(|r| r.bible.picked.take()) {
                tx.copy(picked.text);
            }
            tx.clear_text_selection();
        }))
        .children(r.bible.picked_a_mark().then(|| {
            ui::bar_item("menu-remove", "Remove").on_press_tx(|s: &mut App, tx: &mut Tx| {
                act(s, |r, lib, _| r.bible.mark(&lib.db, None));
                tx.clear_text_selection();
            })
        }))
}

/// The panel over the Bible that goes to another book, chapter or verse.
fn index(r: &Reader, p: &Palette, open: Tab) -> El {
    let bible = &r.bible;
    let choice = |key: &'static str, name: &'static str, to: Tab| {
        tab(key, name, open == to, p).on_press(move |s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.bible.index = Some(to);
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
    // The panel is as tall as its numbers need, up to the room under the head of the Bible.
    let tallest = (r.window.get().1 - BAR_HEIGHT - 62.0).min(560.0);
    let height = count.map_or(tallest, |count| {
        let rows = f32::from(count.div_ceil(6).max(1));
        (96.0 + rows * 32.0 + (rows - 1.0) * CELL_GAP).min(tallest)
    });
    let panel = col().key("bible-index").absolute(12.0, 46.0).w(6.0 * CELL + 5.0 * CELL_GAP + 24.0).h(height).px(12.0).pt(12.0).gap(12.0).radius(RADIUS_SHEET).continuous_corners().fill(p.panel)
        .child(tabs)
        .child(col().key("bible-places").w_full().grow(1.0).min_h(0.0).child(list.pb(12.0)).scroll(ScrollSpec::default()))
        // A press outside the panel puts it away. The buttons over it, in the head of the
        // Bible, do their own work: one of them is the button that opened the panel.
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

/// The books of the two testaments, each with the number of its chapters.
fn books(r: &Reader, p: &Palette) -> El {
    let here = r.bible.place.book;
    let book = |i: usize| {
        let line = row().key(format!("bible-book-{i}")).role("link").h(32.0).px(8.0).gap(8.0).center_y().radius(RADIUS_CONTROL)
            .child(text(BOOKS[i].name).font(face(13.0, if i == here { 500.0 } else { 400.0 }, 16.0)).color(p.ink))
            .child(ui::leader(p))
            .child(text(BOOKS[i].chapters.to_string()).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                let Some(r) = &mut s.reader else { return };
                r.bible.browsed = i;
                if BOOKS[i].chapters > 1 {
                    r.bible.index = Some(Tab::Chapter);
                    return;
                }
                // A book of one chapter has no chapters to choose from.
                r.bible.index = Some(Tab::Verse);
                show(s, Passage::chapter(i, 1), tx);
            });
        if i == here { line.fill(p.plinth) } else { line.hover_fill(p.hover()) }
    };
    col().w_full()
        .child(part("Old Testament", p))
        .children((0..NEW_TESTAMENT).map(book))
        .child(part("New Testament", p).pt(16.0))
        .children((NEW_TESTAMENT..BOOKS.len()).map(book))
}

/// The label over a part of a list.
fn part(title: &str, p: &Palette) -> El {
    text(title).font(small_caps(tracked(face(13.0, 500.0, 16.0), 0.06))).color(p.label).px(8.0).pt(4.0).pb(8.0)
}

fn cell(number: u16, here: bool, p: &Palette) -> El {
    let cell = row().key(format!("bible-cell-{number}")).role("button").size(CELL, 32.0).center().radius(RADIUS_CONTROL)
        .child(text(number.to_string()).font(tabular(face(13.0, if here { 500.0 } else { 400.0 }, 16.0))).color(p.ink));
    if here { cell.fill(p.plinth) } else { cell.hover_fill(p.hover()) }
}