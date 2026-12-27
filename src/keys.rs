use crate::actions;
use crate::reader::{Layout, view};
use crate::state::{App, Nav, Screen};
use rune::{Key, KeyEvent, Tx};

pub fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if zoom(s, event) {
        return true;
    }
    if s.sheet.is_some() {
        return false;
    }
    if s.find.as_ref().is_some_and(|find| find.open) {
        return crate::find::on_key(s, event);
    }
    if s.fetch.is_some() {
        return crate::fetch::on_key(s, event);
    }
    match s.screen {
        Screen::Reader => reader(s, event, tx),
        Screen::Library => library(s, event, tx),
        Screen::FirstRun | Screen::States => false,
    }
}

fn zoom(s: &mut App, event: &KeyEvent) -> bool {
    let zoom = match &event.key {
        Key::Command('=' | '+') => s.zoom + 0.1,
        Key::Command('-') => s.zoom - 0.1,
        Key::Command('0') => 1.0,
        _ => return false,
    };
    s.set_zoom(zoom);
    true
}

fn library(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let chosen: Vec<i64> = s.selected.iter().copied().collect();
    match &event.key {
        Key::Command('f') => tx.focus(if s.nav == Nav::Text { "text-input" } else { "search-input" }, false),
        Key::Command('o') => actions::pick_books(tx),
        Key::Command('a') if !matches!(s.nav, Nav::Highlights | Nav::Text | Nav::Stats) => s.tick_all(true),
        Key::Escape if !s.selected.is_empty() => s.tick_all(false),
        Key::Enter if chosen.len() == 1 => actions::open(s, chosen[0]),
        Key::Backspace | Key::Delete if !chosen.is_empty() => actions::ask_remove(s, chosen),
        _ => return false,
    }
    true
}

fn reader(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(r) = &mut s.reader else { return false };
    let space = matches!(&event.key, Key::Text(t) if t == " ");
    // Nothing moves or changes behind an open picture.
    if r.zoomed.is_some() {
        match &event.key {
            Key::Escape => r.zoomed = None,
            Key::Command('f') if event.mods.shift => view::toggle_zen(s, tx),
            Key::Up | Key::Down | Key::Left | Key::Right | Key::PageUp | Key::PageDown | Key::Home | Key::End => {}
            _ if space => {}
            _ => return false,
        }
        return true;
    }
    if matches!(event.key, Key::Up | Key::Down) && event.mods == Default::default() {
        if r.note.is_some() {
            return false;
        }
        let down = matches!(event.key, Key::Down);
        if r.look.pages() {
            view::turn(s, down, tx);
        } else {
            r.pause();
            let line = r.look.line();
            let offset = r.scroll.get() + if down { line } else { -line };
            tx.scroll_to_instant("page", 0.0, offset.max(0.0));
        }
        return true;
    }
    if r.look.layout == Layout::AutoScroll && (r.auto || space) {
        r.auto = space && !r.auto;
        tx.request_poll();
        return true;
    }
    let paged = r.look.pages();
    match &event.key {
        Key::Escape if r.note.take().is_some() || r.picked.take().is_some() || r.marked.take().is_some() || r.bible.picked.take().is_some() => tx.clear_text_selection(),
        Key::Escape if r.bible.index.take().is_some() => {}
        Key::Escape if r.appearance => r.appearance = false,
        Key::Escape if r.panel.is_some() => r.show_panel(None),
        Key::Escape if r.bible.open => crate::bible::view::toggle(s, tx),
        Key::Escape if r.zen.get() => view::toggle_zen(s, tx),
        Key::Escape => view::close(s, tx),
        Key::Command('z') if !event.mods.shift => view::keep(s, |r, lib, _| r.undo(lib)),
        Key::Command('[') => view::go_back(s, tx),
        Key::Command('d') => view::bookmark(s, tx),
        Key::Command('f') if event.mods.shift => view::toggle_zen(s, tx),
        Key::Command('f') => view::find(s, tx),
        Key::Right | Key::PageDown if paged => view::turn(s, true, tx),
        Key::Left | Key::PageUp if paged => view::turn(s, false, tx),
        _ if space && paged => view::turn(s, !event.mods.shift, tx),
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Book, Chapter, Kind, html::Block};
    use crate::library::{Library, db::Place};
    use crate::reader::{NoteDraft, Panel, Picked, Reader};
    use rune::{Env, GesturePhase, Mods, Runtime, TextEdit};

    fn reading(name: &str, layout: Layout) -> (std::path::PathBuf, Runtime<App>) {
        let block = |i| Block { kind: Kind::Para, text: format!("Paragraph {i} says that a whale is a large fish with a horizontal tail."), paragraph: true, ..Block::default() };
        let book = Book { chapters: [0..200, 200..203].map(|part| Chapter { title: String::new(), blocks: part.map(block).collect() }).into(), ..Book::default() };
        opened(name, book, layout)
    }

    fn opened(name: &str, book: Book, layout: Layout) -> (std::path::PathBuf, Runtime<App>) {
        let dir = std::env::temp_dir().join(format!("ribbon-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = Library::open(&dir).unwrap();
        lib.db.add_book("a.epub", "epub", &book.meta, (1000, book.words()), None, 1000).unwrap();
        let mut reader = Reader::new(&lib, lib.db.books().unwrap().remove(0), book, Place { block: 80, ..Place::default() }, None);
        reader.look.layout = layout;
        reader.retype();
        let mut app = App::blank(dir.clone());
        (app.lib, app.reader, app.screen) = (Some(lib), Some(reader), Screen::Reader);
        let mut rt = Runtime::new(app, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        rt.frame(0.02);
        (dir, rt)
    }

    fn press(rt: &mut Runtime<App>, key: Key, shift: bool) {
        rt.key(KeyEvent { key, mods: Mods { shift, ..Mods::default() } });
        rt.frame(0.02);
        rt.frame(0.02);
    }

    fn open(rt: &mut Runtime<App>) -> &mut Reader {
        rt.state.reader.as_mut().unwrap()
    }

    #[test]
    fn redo_does_not_remove_a_highlight() {
        let (dir, mut rt) = reading("redo", Layout::Scroll);
        for offset in [0, 10] {
            let App { lib, reader, .. } = &mut rt.state;
            let reader = reader.as_mut().unwrap();
            let start = Place { offset, ..Place::default() };
            reader.picked = Some(Picked { start, end: Place { offset: offset + 5, ..start }, text: "words".into() });
            reader.highlight(lib.as_ref().unwrap(), 1).unwrap().unwrap();
        }
        press(&mut rt, Key::Command('z'), false);
        press(&mut rt, Key::Command('z'), true);
        assert_eq!(open(&mut rt).highlights.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_search_field_takes_the_keys_after_command_f() {
        let (dir, mut rt) = reading("find", Layout::Pages);
        press(&mut rt, Key::Command('f'), false);
        for typed in ["w", "h", " ", "a"] {
            press(&mut rt, Key::Text(typed.into()), false);
        }
        assert_eq!(open(&mut rt).find.text, "wh a");
        assert_eq!(open(&mut rt).place.block, 80);

        open(&mut rt).find.text = "whale".into();
        press(&mut rt, Key::Enter, false);
        for _ in 0..10 {
            rt.wheel(160.0, 500.0, -400.0);
            rt.frame(0.2);
        }
        assert!(rt.find("find").is_none());
        rt.update(|_: &mut App, tx| tx.blur());
        press(&mut rt, Key::Command('f'), false);
        assert_eq!(rt.presented_focus_key(), Some("find"));
        press(&mut rt, Key::Escape, false);
        assert!(open(&mut rt).panel.is_none());
        press(&mut rt, Key::Right, false);
        assert_ne!(open(&mut rt).place.block, 80);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_note(rt: &mut Runtime<App>, note: &str) {
        rt.update(|s, tx| {
            s.reader.as_mut().unwrap().tick(0.0, tx);
        });
        rt.frame(0.2);
        let App { lib, reader, .. } = &mut rt.state;
        let reader = reader.as_mut().unwrap();
        let start = reader.place;
        reader.picked = Some(Picked { start, end: Place { offset: 9, ..start }, text: "Paragraph".into() });
        let highlight = reader.highlight(lib.as_ref().unwrap(), 1).unwrap().unwrap();
        reader.note = Some(NoteDraft { highlight, edit: TextEdit::new(note) });
        rt.invalidate();
        rt.frame(0.2);
    }

    #[test]
    fn a_note_that_is_out_of_view_is_saved_when_other_words_are_selected() {
        let (dir, mut rt) = reading("note", Layout::Scroll);
        write_note(&mut rt, "mine");
        assert!(rt.find("note").is_some());
        for _ in 0..20 {
            rt.wheel(700.0, 500.0, -400.0);
            rt.frame(0.2);
        }
        assert!(rt.find("note").is_none());
        let below = open(&mut rt).place.block + 4;
        let (x, y) = rt.find(&format!("b0-{below}")).unwrap();
        rt.pointer_down(x - 100.0, y);
        rt.pointer_move(x + 40.0, y);
        rt.pointer_up(x + 40.0, y);
        rt.frame(0.2);
        assert!(open(&mut rt).note.is_none());
        assert_eq!(open(&mut rt).highlights[0].note, "mine");
        assert!(rt.find("selection-menu").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_book_stays_open_while_its_note_cannot_be_saved() {
        let (dir, mut rt) = reading("unsaved", Layout::Scroll);
        write_note(&mut rt, "mine");
        let other = rusqlite::Connection::open(dir.join(crate::library::DB_NAME)).unwrap();
        other.execute_batch("CREATE TRIGGER a BEFORE UPDATE ON highlights BEGIN SELECT RAISE(ABORT, 'full'); END;").unwrap();
        rt.update(view::close);
        assert_eq!(open(&mut rt).note.as_ref().unwrap().edit.text, "mine");
        assert!(rt.state.notice.is_some());
        other.execute_batch("DROP TRIGGER a;").unwrap();
        rt.update(view::close);
        assert!(rt.state.reader.is_none());
        assert_eq!(rt.state.lib.as_ref().unwrap().db.highlights(None).unwrap()[0].note, "mine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_do_not_move_the_book_behind_an_open_picture() {
        for layout in [Layout::Pages, Layout::Scroll] {
            let (dir, mut rt) = reading("picture", layout);
            open(&mut rt).zoomed = Some("picture".into());
            let before = (open(&mut rt).place, open(&mut rt).scroll.get());
            for key in [Key::Right, Key::PageDown, Key::Down, Key::End, Key::Text(" ".into()), Key::Left, Key::Home] {
                press(&mut rt, key, false);
                assert_eq!((open(&mut rt).place, open(&mut rt).scroll.get()), before);
            }
            press(&mut rt, Key::Escape, false);
            assert!(open(&mut rt).zoomed.is_none());
            assert!(rt.state.screen == Screen::Reader);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_narrow_window_shows_the_panel_or_the_bible() {
        let (dir, mut rt) = reading("narrow", Layout::Scroll);
        let shown = |rt: &mut Runtime<App>| (open(rt).panel.is_some(), open(rt).bible.open);
        rt.update(crate::bible::view::toggle);
        press(&mut rt, Key::Command('f'), false);
        assert_eq!(shown(&mut rt), (true, true));
        rt.set_viewport((960.0, 600.0), 1.0);
        rt.frame(0.02);
        rt.frame(0.02);
        assert_eq!(shown(&mut rt), (false, true));
        press(&mut rt, Key::Command('f'), false);
        assert_eq!(shown(&mut rt), (true, false));
        rt.update(crate::bible::view::toggle);
        assert_eq!(shown(&mut rt), (false, true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tap(rt: &mut Runtime<App>, key: &str) {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    }

    #[test]
    fn space_turns_the_page_after_a_click_on_a_chapter_of_the_bible() {
        let (dir, mut rt) = reading("bible-space", Layout::Pages);
        rt.update(crate::bible::view::toggle);
        open(&mut rt).bible.index = Some(crate::bible::Tab::Chapter);
        rt.invalidate();
        rt.frame(0.2);
        rt.frame(0.2);
        tap(&mut rt, "bible-cell-1");
        assert!(matches!(open(&mut rt).bible.index, Some(crate::bible::Tab::Verse)));
        let place = open(&mut rt).place;
        press(&mut rt, Key::Text(" ".into()), false);
        assert!(open(&mut rt).bible.index.is_some() && open(&mut rt).place > place);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Shows the place where the reader is, as the poll of the app does.
    fn settle(rt: &mut Runtime<App>) {
        rt.update(|s, tx| {
            s.reader.as_mut().unwrap().tick(0.0, tx);
        });
        rt.frame(0.2);
        rt.frame(0.2);
    }

    fn select(rt: &mut Runtime<App>, from: &str, to: &str) {
        let (from, to) = (rt.find(from).unwrap(), rt.find(to).unwrap());
        rt.pointer_down(from.0 - 100.0, from.1);
        rt.pointer_move(to.0, to.1 + 40.0);
        rt.pointer_up(to.0, to.1 + 40.0);
        rt.frame(0.2);
    }

    fn run(rt: &mut Runtime<App>, clock: &mut f64, seconds: f64) {
        for _ in 0..(seconds / 0.05) as usize {
            *clock += 0.05;
            rt.update(|s, tx| {
                s.reader.as_mut().unwrap().tick(*clock, tx);
            });
            rt.frame(0.05);
        }
    }

    #[test]
    fn auto_scroll_starts_at_the_place_follows_a_jump_and_stops_at_the_end() {
        let (dir, mut rt) = reading("auto", Layout::Pages);
        let clock = &mut 0.0;
        run(&mut rt, clock, 0.2);
        let r = open(&mut rt);
        (r.look.layout, r.auto) = (Layout::AutoScroll, true);
        r.retype();
        r.jump = Some(r.place);
        rt.invalidate();
        rt.frame(0.05);
        run(&mut rt, clock, 1.0);
        assert_eq!(open(&mut rt).place.block, 80);
        let before = open(&mut rt).scroll.get();
        run(&mut rt, clock, 5.0);
        let moved = open(&mut rt).scroll.get() - before;
        assert!((60.0..80.0).contains(&moved), "{moved}");

        open(&mut rt).go(Place { block: 150, ..Place::default() });
        *clock += 0.05;
        // One frame can poll two times.
        rt.update(|s, tx| {
            let r = s.reader.as_mut().unwrap();
            r.tick(*clock, tx);
            r.tick(*clock, tx);
        });
        rt.frame(0.05);
        run(&mut rt, clock, 1.0);
        assert!(open(&mut rt).auto);
        assert_eq!(open(&mut rt).place.block, 150);

        let start = Place { block: 153, ..Place::default() };
        open(&mut rt).picked = Some(Picked { start, end: Place { offset: 9, ..start }, text: "John 3:16".into() });
        let depth = open(&mut rt).depth_of(start);
        *clock += 0.05;
        rt.update(|s, tx| {
            crate::bible::view::open(s, crate::bible::reference::find("John 3:16").unwrap(), tx);
            s.reader.as_mut().unwrap().tick(*clock, tx);
        });
        rt.frame(0.05);
        let (_, middle) = rt.find("b0-153").unwrap();
        let top = middle - open(&mut rt).column(0).blocks[153].height / 2.0;
        assert!((top - 52.0 - depth).abs() < 2.0, "{top} {depth}");
        rt.update(crate::bible::view::toggle);
        run(&mut rt, clock, 0.2);

        for _ in 0..40 {
            rt.wheel(700.0, 500.0, -400.0);
            rt.frame(0.05);
        }
        press(&mut rt, Key::Text(" ".into()), false);
        run(&mut rt, clock, 1.0);
        assert!(!open(&mut rt).auto);
        press(&mut rt, Key::Command('f'), false);
        assert!(open(&mut rt).panel.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_jump_shows_the_line_of_the_place() {
        let (dir, mut rt) = reading("line", Layout::Scroll);
        let long = "a whale is a large fish ".repeat(200);
        // The rows around the place are also much higher than Rune expects.
        rewrite(&mut rt, |_| long.trim().into());
        let shows = |rt: &mut Runtime<App>, place: Place| {
            settle(rt);
            settle(rt);
            let (_, middle) = rt.find(&format!("b{}-{}", place.chapter, place.block)).unwrap();
            let r = open(rt);
            let column = r.column(place.chapter);
            let (laid, line) = (&column.blocks[place.block], r.look.line());
            let lead = if place.chapter == 1 { 3.0 * line } else { 0.0 };
            let top = middle + (lead - laid.height) / 2.0;
            assert!(laid.height > 900.0);
            let shown = top + laid.line_top(place.offset, line);
            assert!((52.0..900.0 - line).contains(&shown), "{place:?}: {shown}");
            top > 52.0
        };
        for (chapter, block) in [(0, 150), (1, 0)] {
            for (offset, from_the_top) in [(long.len() - 10, false), (300, true), (0, true)] {
                let place = Place { chapter, block, offset };
                open(&mut rt).go(place);
                rt.invalidate();
                assert_eq!(shows(&mut rt, place), from_the_top);
                assert_eq!(open(&mut rt).place, place);
            }
        }
        let start = Place { block: 150, offset: long.len() - 30, ..Place::default() };
        open(&mut rt).picked = Some(Picked { start, end: Place { offset: long.len() - 10, ..start }, text: "John 3:16".into() });
        rt.update(|s, tx| crate::bible::view::open(s, crate::bible::reference::find("John 3:16").unwrap(), tx));
        assert!(!shows(&mut rt, start));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_way_back_goes_over_two_jumps_to_the_page_that_the_reader_left() {
        for (name, layout) in [("back-pages", Layout::Pages), ("back-scroll", Layout::Scroll)] {
            let (dir, mut rt) = reading(name, layout);
            settle(&mut rt);
            let left = open(&mut rt).place;
            for block in [150, 10] {
                open(&mut rt).place.block = block;
                press(&mut rt, Key::Command('d'), false);
            }
            open(&mut rt).go(left);
            open(&mut rt).show_panel(Some(crate::reader::Panel::Bookmarks));
            rt.invalidate();
            settle(&mut rt);
            for (mark, block) in [(1, 150), (2, 10)] {
                tap(&mut rt, &format!("bookmark-{mark}"));
                settle(&mut rt);
                assert_eq!(open(&mut rt).place.block, block);
            }
            press(&mut rt, Key::Command('['), false);
            settle(&mut rt);
            assert_eq!(open(&mut rt).place, left);
            assert!(rt.find("go-back").is_none());
            press(&mut rt, Key::Command('['), false);
            assert_eq!(open(&mut rt).place, left);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_next_book_of_a_series_waits_for_a_note_that_is_not_saved() {
        let (dir, mut rt) = reading("series", Layout::Scroll);
        std::fs::write(dir.join("next.fb2"), "<FictionBook><body><section><p>Next.</p></section></body></FictionBook>").unwrap();
        let next = crate::book::Meta { series: "Whales".into(), series_index: 2.0, ..Default::default() };
        rt.state.lib.as_ref().unwrap().db.add_book("next.fb2", "fb2", &next, (100, 1), None, 1000).unwrap();
        rt.state.refresh();
        let App { lib, reader, .. } = &mut rt.state;
        let (lib, r) = (lib.as_ref().unwrap(), reader.as_mut().unwrap());
        (r.row.series, r.row.series_index) = ("Whales".into(), 1.0);
        r.picked = Some(Picked { start: Place::default(), end: Place { offset: 4, ..Place::default() }, text: "Para".into() });
        let highlight = r.highlight(lib, 1).unwrap().unwrap();
        r.note = Some(NoteDraft { highlight, edit: TextEdit::new("mine") });
        r.go(Place { chapter: 1, block: 2, offset: 0 });
        let other = rusqlite::Connection::open(dir.join(crate::library::DB_NAME)).unwrap();
        other.execute_batch("CREATE TRIGGER a BEFORE UPDATE ON highlights BEGIN SELECT RAISE(ABORT, 'full'); END;").unwrap();
        rt.invalidate();
        settle(&mut rt);
        tap(&mut rt, "next-in-series");
        assert_eq!(open(&mut rt).note.as_ref().map(|draft| draft.edit.text.as_str()), Some("mine"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zen_stops_when_the_window_leaves_full_screen() {
        let (dir, mut rt) = reading("zen", Layout::Pages);
        rt.update(view::toggle_zen);
        // Some systems confirm full screen later.
        rt.frame(0.05);
        assert!(open(&mut rt).zen.get());
        for full in [true, false] {
            rt.set_full_screen(full);
            rt.frame(0.05);
            assert_eq!(open(&mut rt).zen.get(), full);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flick_turns_one_spread() {
        use rune::{GesturePhase, WheelEvent};
        let (dir, mut rt) = reading("flick", Layout::Pages);
        let mut flick = |fingers: &[f32], coast: &[f32]| {
            let spread = |rt: &mut Runtime<App>| {
                let r = open(rt);
                r.local_page(r.place) / 2
            };
            let first = spread(&mut rt);
            [(fingers, false), (coast, true)].map(|(deltas, momentum)| {
                let last = [(0.0, GesturePhase::Ended)];
                let moves = deltas.iter().enumerate().map(|(i, dx)| (*dx, if i == 0 { GesturePhase::Began } else { GesturePhase::Moved }));
                for (dx, phase) in moves.chain(last) {
                    rt.wheel_event(WheelEvent::new(dx, 0.0).at(700.0, 400.0).phase(phase).precise(true).momentum(momentum));
                    rt.frame(0.016);
                }
                spread(&mut rt) - first
            })
        };
        let coast: Vec<f32> = (0..40).map(|i| -90.0 * 0.92f32.powi(i)).collect();
        assert_eq!(flick(&[-20.0, -90.0, -150.0, -150.0], &coast), [1, 1]);
        assert_eq!(flick(&[-20.0, -90.0], &coast), [0, 1]);
        assert_eq!(flick(&[-20.0, -90.0, -150.0, -150.0], &[]), [1, 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scroll_counts_the_words_that_the_user_had_the_time_to_read() {
        let (dir, mut rt) = reading("speed", Layout::Scroll);
        (rt.state.demo, rt.state.now) = (true, crate::state::now());
        settle(&mut rt);
        let read = |rt: &Runtime<App>| rt.state.lib.as_ref().unwrap().db.reading().unwrap().iter().fold((0, 0), |sum, read| (sum.0 + read.seconds, sum.1 + read.words));
        let first = open(&mut rt).place.block;
        for _ in 0..8 {
            rt.state.now += 60;
            for frame in 0..6 {
                rt.state.now += i64::from(frame == 3);
                rt.wheel(700.0, 500.0, -50.0);
                rt.frame(0.02);
            }
        }
        let passed = (open(&mut rt).place.block - first) as i64 * 14;
        let (seconds, words) = read(&rt);
        assert!(seconds >= 8 * 60 && (words - passed).abs() < passed / 10, "{words} of {passed} words");

        rt.state.now += 60;
        for _ in 0..30 {
            rt.wheel(700.0, 500.0, -400.0);
            rt.frame(0.02);
        }
        assert!(read(&rt).1 - words < 300, "{} words in one second", read(&rt).1 - words);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_jump_is_not_words_read() {
        for layout in [Layout::Pages, Layout::Scroll] {
            let (dir, mut rt) = reading("jump", layout);
            (rt.state.demo, rt.state.now) = (true, crate::state::now() + 60);
            settle(&mut rt);
            let App { lib, reader, .. } = &mut rt.state;
            let (lib, reader) = (lib.as_ref().unwrap(), reader.as_mut().unwrap());
            let here = reader.place;
            reader.place.block = 170;
            reader.toggle_bookmark(lib, 1).unwrap();
            reader.place = here;
            reader.show_panel(Some(crate::reader::Panel::Bookmarks));
            rt.invalidate();
            rt.frame(0.2);
            tap(&mut rt, "bookmark-1");
            settle(&mut rt);
            assert_eq!(open(&mut rt).place.block, 170, "{layout:?}");
            if layout == Layout::Pages {
                press(&mut rt, Key::Right, false);
            }
            let read = rt.state.lib.as_ref().unwrap().db.reading().unwrap();
            assert!((60..70).contains(&read[0].seconds) && read[0].words == 0, "{layout:?}: {read:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn words_of_two_chapters_get_the_menu_and_a_mark_in_each() {
        let (dir, mut rt) = reading("chapters", Layout::Scroll);
        open(&mut rt).go(Place { block: 198, ..Place::default() });
        settle(&mut rt);
        select(&mut rt, "b0-199", "b1-0");
        tap(&mut rt, "tint-Green");
        let marks: Vec<_> = open(&mut rt).highlights.iter().map(|h| (h.start.chapter, h.start.block, h.end.chapter, h.end.block)).collect();
        assert_eq!(marks, [(0, 199, 0, 199), (1, 0, 1, 0)]);
        press(&mut rt, Key::Command('z'), false);
        assert!(open(&mut rt).highlights.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_z_takes_back_a_mark_in_the_bible_first() {
        let (dir, mut rt) = reading("undo", Layout::Scroll);
        settle(&mut rt);
        let block = open(&mut rt).place.block + 1;
        select(&mut rt, &format!("b0-{block}"), &format!("b0-{block}"));
        tap(&mut rt, "tint-Green");
        assert_eq!(open(&mut rt).highlights.len(), 1);
        rt.update(crate::bible::view::toggle);
        for tint in ["tint-Yellow", "tint-Green"] {
            open(&mut rt).bible.picked = Some(crate::bible::Picked { first: 2, last: 3, text: String::new() });
            rt.invalidate();
            rt.frame(0.2);
            tap(&mut rt, tint);
        }
        let marks = |rt: &mut Runtime<App>| (open(rt).highlights.len(), open(rt).bible.marks.values().map(|pen| pen.0.name()).collect::<Vec<_>>());
        assert_eq!(marks(&mut rt), (1, vec!["Green", "Green"]));
        press(&mut rt, Key::Command('z'), false);
        assert_eq!(marks(&mut rt), (1, vec!["Yellow", "Yellow"]));
        press(&mut rt, Key::Command('z'), false);
        assert_eq!(marks(&mut rt), (1, vec![]));
        assert!(crate::bible::Bible::new(&rt.state.lib.as_ref().unwrap().db).marks.is_empty());
        press(&mut rt, Key::Command('z'), false);
        assert_eq!(marks(&mut rt), (0, vec![]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn return_in_the_search_panel_keeps_the_places_of_the_library_search() {
        use crate::library::text::{Listed, TextIndex};
        use crate::text_search::{TextSearch, open_place, poll, set_words};
        let (dir, mut rt) = reading("places", Layout::Scroll);
        let file = dir.join("search.db");
        let index = TextIndex::open(&file).unwrap();
        let id = open(&mut rt).row.id;
        index.add(&Listed { id, path: "a.epub".into(), size: 1000 }, &open(&mut rt).book).unwrap();
        rt.state.text = Some(TextSearch::start(&file, Default::default(), None));
        set_words(&mut rt.state, "tail whale");
        rt.update(|s, tx| drop(poll(s, tx)));
        let hit = index.hits_in(id, "tail whale").unwrap().remove(7);
        rt.update(|s, tx| open_place(s, &hit, tx));
        rt.frame(0.2);
        assert_eq!(open(&mut rt).found.len(), 203);
        tap(&mut rt, "find");
        for (words, places) in [("tail whale", 203), ("\"large fish\" -7", 202), ("whale is", 203), ("zebra", 0), ("horiz*", 203), ("tail whale", 203)] {
            open(&mut rt).find.text = words.into();
            press(&mut rt, Key::Enter, false);
            assert_eq!(open(&mut rt).found.len(), places, "{words}");
        }
        index.forget(id).unwrap();
        open(&mut rt).library_words = "whale is".into();
        open(&mut rt).find.text = "whale is".into();
        press(&mut rt, Key::Enter, false);
        assert_eq!(open(&mut rt).found.len(), 203);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_that_cannot_be_written_keeps_the_selection_and_tells_the_user() {
        let (dir, mut rt) = reading("full", Layout::Scroll);
        settle(&mut rt);
        let block = open(&mut rt).place.block + 1;
        let other = rusqlite::Connection::open(dir.join(crate::library::DB_NAME)).unwrap();
        let refuse = |what: &str| other.execute_batch(&format!("CREATE TRIGGER a BEFORE {what} BEGIN SELECT RAISE(ABORT, 'full'); END;")).unwrap();
        let let_in = || other.execute_batch("DROP TRIGGER a;").unwrap();

        refuse("INSERT ON highlights");
        select(&mut rt, &format!("b0-{block}"), &format!("b0-{block}"));
        for item in ["tint-Green", "menu-note"] {
            tap(&mut rt, item);
            assert!(rt.state.notice.take().is_some());
            assert!(rt.find("selection-menu").is_some() && open(&mut rt).note.is_none());
        }
        let_in();
        tap(&mut rt, "tint-Green");
        assert_eq!((open(&mut rt).highlights.len(), &rt.state.notice), (1, &None));

        refuse("DELETE ON highlights");
        press(&mut rt, Key::Command('z'), false);
        assert_eq!(open(&mut rt).highlights.len(), 1);
        assert!(rt.state.notice.take().is_some());
        let_in();

        refuse("INSERT ON bookmarks");
        open(&mut rt).show_bar();
        rt.invalidate();
        rt.frame(0.2);
        tap(&mut rt, "tool-bookmark");
        assert!(rt.state.notice.take().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mouse_wheel_does_not_move_the_page_sideways() {
        let (dir, mut rt) = reading("wheel", Layout::Pages);
        let place = open(&mut rt).place;
        let mut wheel = |dx: f32, dy: f32, phase: GesturePhase| {
            rt.wheel_event(rune::WheelEvent::new(dx, dy).at(700.0, 400.0).phase(phase));
            rt.frame(0.016);
            open(&mut rt).swipe
        };
        assert_eq!([-40.0; 10].map(|dx| wheel(dx, 0.0, GesturePhase::Moved)), [0.0; 10]);
        // A gesture up and down ends too, and the wheel after it does not continue it.
        for (dx, dy, phase) in [(0.0, -30.0, GesturePhase::Began), (0.0, -30.0, GesturePhase::Moved), (0.0, 0.0, GesturePhase::Ended)] {
            wheel(dx, dy, phase);
        }
        assert_eq!([-40.0; 10].map(|dx| wheel(dx, 0.0, GesturePhase::Moved)), [0.0; 10]);
        wheel(-40.0, 0.0, GesturePhase::Began);
        assert_eq!(wheel(-40.0, 0.0, GesturePhase::Moved), -80.0);
        assert_eq!(open(&mut rt).place, place);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn statistics_stop_the_auto_scroll() {
        let (dir, mut rt) = reading("stats", Layout::AutoScroll);
        settle(&mut rt);
        rt.pointer_move(700.0, 20.0);
        rt.frame(0.2);
        open(&mut rt).auto = true;
        tap(&mut rt, "tool-stats");
        assert!(rt.state.sheet.is_some());
        assert!(!open(&mut rt).auto);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_frame_lays_out_only_a_part_of_a_long_chapter() {
        let para = |i| Block { kind: Kind::Para, text: format!("Paragraph {i} says that a whale is a large fish with a horizontal tail."), paragraph: true, ..Block::default() };
        let mut blocks: Vec<Block> = (0..6_000).map(para).collect();
        blocks[0] = Block { kind: Kind::Heading(1), text: "Chapter 1".into(), ..Block::default() };
        blocks[1] = Block { kind: Kind::Heading(2), text: "Loomings".into(), ..Block::default() };
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks }], ..Book::default() };
        let (dir, mut rt) = opened("long", book, Layout::Scroll);
        let in_part = |rt: &mut Runtime<App>| open(rt).flow.borrow().laid(0).is_none();
        settle(&mut rt);
        assert!(in_part(&mut rt), "the book opens");
        let widths = &mut (1..).map(|n| 1440.0 - 10.0 * n as f32);
        for (block, panel) in [(80, None), (80, Some(Panel::Contents)), (3_000, Some(Panel::Bookmarks)), (1, None)] {
            let r = open(&mut rt);
            r.place = Place { block, ..Place::default() };
            r.column(0);
            r.toggle_bookmark(&Library::open(&dir).unwrap(), 0).unwrap();
            r.show_panel(panel);
            r.jump = Some(r.place);
            rt.set_viewport((widths.next().unwrap(), 900.0), 1.0);
            settle(&mut rt);
            assert!(in_part(&mut rt), "a jump to {block}");
            assert!(rt.find(&format!("b0-{}", if block == 1 { 0 } else { block })).is_some());
            rt.set_viewport((widths.next().unwrap(), 900.0), 1.0);
            rt.frame(0.02);
            rt.frame(0.02);
            assert!(in_part(&mut rt), "a resize at {block}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Gives the paragraphs of the book a different text.
    fn rewrite(rt: &mut Runtime<App>, text: impl Fn(usize) -> String) {
        let r = open(rt);
        let blocks = std::rc::Rc::make_mut(&mut r.book).chapters.iter_mut().flat_map(|c| &mut c.blocks);
        blocks.enumerate().for_each(|(i, block)| block.text = text(i));
        let mut flow = r.flow.borrow_mut();
        let rev = flow.rev + 1;
        *flow = crate::reader::flow::Flow::new(flow.ty, &r.book);
        flow.rev = rev;
        drop(flow);
        rt.invalidate();
        rt.frame(0.2);
    }

    /// The point at 150 in a line of a block.
    fn line(rt: &Runtime<App>, key: &str, line: usize) -> (f32, f32) {
        let [x, y, _, _] = rect(rt, key);
        (x + 150.0, y + 29.0 * (line as f32 + 0.5))
    }

    fn rect(rt: &Runtime<App>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}")).rect
    }

    /// Drags through some points in steps, with a frame for each step, as a mouse does.
    fn drag(rt: &mut Runtime<App>, points: &[(f32, f32)]) {
        rt.pointer_down(points[0].0, points[0].1);
        for pair in points.windows(2) {
            for step in 1..=8 {
                let part = step as f32 / 8.0;
                rt.pointer_move(pair[0].0 + (pair[1].0 - pair[0].0) * part, pair[0].1 + (pair[1].1 - pair[0].1) * part);
                rt.frame(0.016);
            }
        }
        let last = points[points.len() - 1];
        // The user can hold the button for some time before the release.
        (0..60).for_each(|_| { rt.frame(0.016); });
        let marks = open(rt).reach.marks.clone();
        assert!(marks.iter().all(|mark| rt.elements().iter().any(|e| e.path == mark.path())), "{marks:?}");
        rt.pointer_move(last.0 + 1.0, last.1);
        rt.frame(0.016);
        rt.pointer_up(last.0 + 1.0, last.1);
        rt.frame(0.2);
        rt.frame(0.2);
    }

    fn copy(rt: &mut Runtime<App>) -> rune::ClipboardContent {
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.key(KeyEvent { key: Key::Command('c'), mods: Mods { cmd: true, ..Mods::default() } });
        rt.frame(0.02);
        clipboard.content().unwrap()
    }

    #[test]
    fn a_copy_has_the_words_as_the_book_has_them() {
        let (dir, mut rt) = reading("copy", Layout::Scroll);
        let book = std::rc::Rc::make_mut(&mut open(&mut rt).book);
        book.indented = true;
        book.chapters[0].blocks[0].kind = Kind::Heading(1);
        let text = ["Loomings", "Call me Ishmael. Some years ago", "a < b & c\nin verse"];
        book.chapters[0].blocks[2].marks = vec![crate::book::Mark { range: 13..15, italic: true, bold: false }];
        rewrite(&mut rt, |i| text.get(i).unwrap_or(&"more").to_string());
        open(&mut rt).go(Place::default());
        settle(&mut rt);
        let (from, to) = (line(&rt, "text-b0-1", 0), line(&rt, "text-b0-2", 1));
        drag(&mut rt, &[(from.0 - 150.0, from.1), (to.0 + 300.0, to.1)]);
        assert!(rt.selected_text().unwrap().starts_with("CALL\u{a0}ME"));
        let copied = copy(&mut rt);
        assert_eq!(copied.text(), "Call me Ishmael. Some years ago\na < b & c\nin verse");
        assert_eq!(copied.html(), Some("<p>Call me Ishmael. Some years ago</p><p>a &lt; b &amp; c<br>in <em>ve</em>rse</p>"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn words_found_in_the_title_of_a_chapter_have_a_band() {
        let (dir, mut rt) = reading("title", Layout::Scroll);
        let mut bands = |kinds: &[Kind], texts: &[&str], block: usize, words: std::ops::Range<usize>| {
            let book = std::rc::Rc::make_mut(&mut open(&mut rt).book);
            (0..3).for_each(|i| book.chapters[0].blocks[i].kind = kinds.get(i).copied().unwrap_or(Kind::Para));
            rewrite(&mut rt, |i| texts.get(i).unwrap_or(&"The loyalty of the father").to_string());
            let r = open(&mut rt);
            r.go(Place::default());
            r.sought = Some(crate::reader::Sought { place: Place { block, ..Place::default() }, words: vec![words] });
            rt.invalidate();
            settle(&mut rt);
            rt.elements().into_iter().filter(|e| e.role == "mark").map(|e| e.text.unwrap_or_default()).collect::<Vec<_>>()
        };
        let heading = Kind::Heading(1);
        assert_eq!(bands(&[heading], &["Etymology"], 0, 0..9), ["Etymology"]);
        assert_eq!(bands(&[heading], &["Chapter 9\nThe Sermon"], 0, 14..20), ["Sermon"]);
        assert_eq!(bands(&[heading], &["Chapter 9\nThe Sermon"], 0, 0..7), ["Chapter"]);
        assert_eq!(bands(&[heading, heading], &["Chapter 9", "The Sermon"], 1, 4..10), ["Sermon"]);
        assert_eq!(bands(&[heading, heading], &["Chapter 9", "The Sermon"], 0, 0..7), ["Chapter"]);
        assert_eq!(bands(&[heading], &["Etymology"], 1, 4..11), ["loyalty"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drag_selects_from_one_page_to_the_other() {
        let (dir, mut rt) = reading("spread", Layout::Pages);
        open(&mut rt).place = Place::default();
        rewrite(&mut rt, |i| format!("Paragraph {i} {}ends here.", "says that a whale is a large fish ".repeat(2 + i * 7 % 5 * 2)));
        settle(&mut rt);
        // Block 4 is on the two pages.
        let (left, right) = (line(&rt, "left-b0-1", 1), line(&rt, "right-b0-6", 1));
        let (up, below) = (line(&rt, "left-b0-0", 0), line(&rt, "left-b0-3", 2));
        let mut selects = |points: &[(f32, f32)]| {
            drag(&mut rt, points);
            assert!(rt.find("selection-menu").is_some(), "no menu after {points:?}");
            let copied = copy(&mut rt).text().to_string();
            let picked = open(&mut rt).picked.clone().unwrap();
            assert_eq!(copied, picked.text);
            assert_eq!(copied.matches("Paragraph 4").count(), usize::from((picked.start.block..=picked.end.block).contains(&4)));
            let column = open(&mut rt).column(0);
            [picked.start, picked.end].map(|place| (place.block, column.blocks[place.block].line_of(place.offset)))
        };
        assert_eq!(selects(&[left, right]), [(1, 1), (6, 1)]);
        assert_eq!(selects(&[left, below]), [(1, 1), (3, 2)]);
        assert_eq!(selects(&[right, left]), [(1, 1), (6, 1)]);
        assert_eq!(selects(&[right, left, up]), [(0, 0), (6, 1)]);
        assert_eq!(selects(&[left, right, below]), [(1, 1), (3, 2)]);
        assert_eq!(selects(&[left, below, right]), [(1, 1), (6, 1)]);
        // The two ends are in one paragraph, which goes on from the left page to the right page.
        let numbers = (0..400).map(|n| n.to_string()).collect::<Vec<_>>().join(" ");
        for (small, step) in [(false, 29.0), (true, 23.0)] {
            std::rc::Rc::make_mut(&mut open(&mut rt).book).chapters[0].blocks[2].small = small;
            rewrite(&mut rt, |i| if i == 2 { numbers.clone() } else { "says that a whale is a large fish ".repeat(18) });
            settle(&mut rt);
            let ([x, y, ..], [right, top, ..]) = (rect(&rt, "left-b0-2"), rect(&rt, "right-b0-2"));
            let row = ((112.0 - top) / step) as usize;
            assert!(row > 0);
            let (above, under) = ((x + 150.0, y + step * 0.5), (right + 150.0, top + step * (row as f32 + 0.5)));
            for points in [[above, under], [under, above]] {
                drag(&mut rt, &points);
                let copied = copy(&mut rt).text().to_string();
                let picked = open(&mut rt).picked.clone().unwrap();
                assert_eq!(copied, picked.text);
                assert!(numbers.contains(&copied) && copied.len() < 500, "{copied}");
                let column = open(&mut rt).column(0);
                assert_eq!([picked.start, picked.end].map(|place| column.blocks[2].line_of(place.offset)), [0, row]);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Marks some words and opens the menu of the mark, or its note.
    fn show_mark(rt: &mut Runtime<App>, start: Place, end: Place, note: bool) {
        let App { lib, reader, .. } = &mut rt.state;
        let reader = reader.as_mut().unwrap();
        reader.note = None;
        reader.picked = Some(Picked { start, end, text: "words".into() });
        let highlight = reader.highlight(lib.as_ref().unwrap(), 1).unwrap().unwrap();
        (reader.marked, reader.note) = if note { (None, Some(NoteDraft { highlight, edit: TextEdit::new("") })) } else { (Some(highlight), None) };
        rt.invalidate();
        settle(rt);
    }

    #[test]
    fn the_menu_of_the_words_is_in_the_window() {
        let (dir, mut rt) = reading("menu", Layout::Scroll);
        rewrite(&mut rt, |_| "says that a whale is a large fish ".repeat(20));
        settle(&mut rt);
        let shown = |rt: &Runtime<App>, key: &str| {
            let [_, y, _, h] = rect(rt, key);
            assert!(y >= 52.0 && y + h <= 900.0, "{key} at {y}");
            (y, y + h)
        };
        // The last line of the selection is at the end of the window, then partly below it.
        let block = open(&mut rt).place.block;
        let key = format!("text-b0-{}", block + 1);
        for bottom in [898.0, 912.0] {
            let end = line(&rt, &key, 4).1 + 14.5;
            rt.wheel(700.0, 500.0, bottom - end);
            rt.frame(0.2);
            let (from, to) = (line(&rt, &key, 4), line(&rt, &key, 4));
            drag(&mut rt, &[(from.0, from.1 - 5.0), (to.0 + 200.0, to.1 - 5.0)]);
            let (_, menu) = shown(&rt, "selection-menu");
            assert!((0.0..=22.0).contains(&(bottom - 29.0 - menu)), "{menu} {bottom}");
        }
        // The menu leaves the page with its words.
        rt.wheel(700.0, 500.0, -900.0);
        (0..6).for_each(|_| { rt.frame(0.2); });
        assert!(rt.find("selection-menu").is_none() || rect(&rt, "selection-menu")[1] + 34.0 <= 52.0);
        rt.wheel(700.0, 500.0, 900.0);
        (0..6).for_each(|_| { rt.frame(0.2); });
        // The mark goes on below the window.
        let place = |block, offset| Place { block, offset, ..Place::default() };
        for (start, end) in [(place(block, 10), place(block + 1, 600)), (place(block, 10), place(block + 9, 600))] {
            show_mark(&mut rt, start, end, false);
            shown(&rt, "highlight-menu");
            show_mark(&mut rt, start, end, true);
            shown(&rt, "note-field");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_menu_of_a_mark_is_on_the_spread_that_shows_a_part_of_it() {
        let (dir, mut rt) = reading("marks", Layout::Pages);
        open(&mut rt).place = Place::default();
        rewrite(&mut rt, |_| "says that a whale is a large fish ".repeat(18));
        settle(&mut rt);
        let r = open(&mut rt);
        let (column, height) = (r.column(0), r.spread().height);
        let page = |block: usize, offset: usize| column.page_of(block, offset, 29.0, height);
        let block = (0..20).find(|&block| page(block, 0) == 1 && page(block, 600) == 2).unwrap();
        let next = Place { block: block + 1, ..Place::default() };
        for note in [false, true] {
            let key = if note { "note-field" } else { "highlight-menu" };
            let place = |block, offset| Place { block, offset, ..Place::default() };
            for (start, end, side, bottom) in [
                (place(block, 0), place(block, 600), 768.0, 808.0),
                (place(0, 0), place(block, 600), 768.0, 808.0),
                (place(0, 0), place(0, 10), 152.0, 112.0 + 29.0),
            ] {
                open(&mut rt).place = Place::default();
                show_mark(&mut rt, start, end, note);
                let menus: Vec<[f32; 4]> = rt.elements().iter().filter(|e| e.key.as_deref() == Some(key)).map(|e| e.rect).collect();
                assert_eq!(menus.len(), 1);
                let [x, y, w, _] = menus[0];
                assert!((x + w / 2.0 - side - 260.0).abs() < 1.0 && (y - bottom - 2.0).abs() < 1.0, "{menus:?}");
            }
            open(&mut rt).place = next;
            show_mark(&mut rt, place(0, 0), place(0, 10), note);
            assert!(rt.find(key).is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_opens_below_the_last_line_of_its_words() {
        for layout in [Layout::Pages, Layout::Scroll] {
            let (dir, mut rt) = reading("field", layout);
            rewrite(&mut rt, |_| "extraordinarily unconventional whale ".repeat(20));
            open(&mut rt).go(Place::default());
            settle(&mut rt);
            let laid = open(&mut rt).column(0);
            let second = (1..300).find(|&at| laid.blocks[0].line_of(at) == 1).unwrap();
            let place = |offset| Place { offset, ..Place::default() };
            for note in [false, true] {
                show_mark(&mut rt, place(0), place(second), note);
                let top = rect(&rt, if layout == Layout::Pages { "left-b0-0" } else { "b0-0" })[1];
                let field = rect(&rt, if note { "note-field" } else { "highlight-menu" })[1];
                assert!((field - top - 31.0).abs() < 1.0, "{layout:?} {note} {field} {top}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_menu_of_a_verse_is_in_the_window() {
        let (dir, mut rt) = reading("verse", Layout::Scroll);
        rt.update(crate::bible::view::toggle);
        settle(&mut rt);
        for bottom in [600.0, 890.0, 910.0] {
            let [_, y, _, h] = rect(&rt, "verse-20");
            rt.wheel(1300.0, 500.0, bottom - y - h);
            rt.frame(0.2);
            let [x, y, w, h] = rect(&rt, "verse-20");
            assert!((y + h - bottom).abs() < 1.0, "{y} {h} {bottom}");
            drag(&mut rt, &[(x + 60.0, y + 10.0), (x + w - 40.0, y + 12.0)]);
            let [_, menu, _, height] = rect(&rt, "verse-menu");
            assert!(menu >= 52.0 && menu + height <= 900.0, "{menu} for {bottom}");
            assert!(menu >= y + h || menu + height <= y, "{menu} is on the verse");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_press_opens_the_link_or_the_smallest_mark_under_it() {
        let (dir, mut rt) = reading("press", Layout::Scroll);
        let link = |range| crate::book::html::Link { range, href: String::new(), to: Some((0, 150)) };
        let blocks = &mut std::rc::Rc::make_mut(&mut open(&mut rt).book).chapters[0].blocks;
        (blocks[0].kind, blocks[0].links) = (Kind::Heading(2), vec![link(8..18)]);
        blocks[1].links = vec![link(20..22)];
        rewrite(&mut rt, |i| ["Chapter 1\nLoomings", "The whale was white.12 Ahab knew it well."].get(i).unwrap_or(&"The whale was white.").to_string());
        let place = |block, offset| Place { block, offset, ..Place::default() };
        open(&mut rt).go(Place::default());
        settle(&mut rt);
        for (start, end) in [(place(1, 4), place(1, 9)), (place(1, 0), place(1, 41)), (place(1, 0), place(3, 20)), (place(3, 0), place(3, 20))] {
            show_mark(&mut rt, start, end, false);
        }
        let style = open(&mut rt).flow.borrow().ty.body();
        let after = |words: &str| (rune::text::measure(words, &[], style, None).0 + 6.0, 10.0);
        let mut opens = |block: usize, (dx, dy): (f32, f32)| {
            let r = open(&mut rt);
            r.go(Place::default());
            r.marked = None;
            rt.invalidate();
            settle(&mut rt);
            let [x, y, ..] = rect(&rt, &format!("text-b0-{block}"));
            rt.pointer_down(x + dx, y + dy);
            rt.pointer_up(x + dx, y + dy);
            rt.frame(0.2);
            (open(&mut rt).marked, open(&mut rt).place.block)
        };
        assert_eq!(opens(1, after("The ")), (Some(1), 0));
        assert_eq!(opens(1, after("The whale was ")), (Some(2), 0));
        assert_eq!(opens(1, after("The whale was white.")), (None, 150));
        assert_eq!(opens(1, after("The whale was white.12 Ahab ")), (Some(2), 0));
        assert_eq!(opens(2, after("The ")), (Some(3), 0));
        assert_eq!(opens(3, after("The ")), (Some(4), 0));
        // The title, the number of the chapter above it, and the word before the number.
        assert_eq!(opens(0, (30.0, 50.0)), (None, 150));
        assert_eq!(opens(0, (66.0, 8.0)), (None, 150));
        assert_eq!(opens(0, (20.0, 8.0)), (None, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_words_that_open_a_chapter_stay_in_the_column() {
        rune::text::add_font(include_bytes!("../assets/fonts/Literata.ttf").to_vec());
        for layout in [Layout::Pages, Layout::Scroll] {
            let (dir, mut rt) = reading("opening", layout);
            let book = std::rc::Rc::make_mut(&mut open(&mut rt).book);
            book.indented = true;
            let blocks = &mut book.chapters[0].blocks;
            (blocks[0].kind, blocks[1].kind, blocks[2].small) = (Kind::Heading(1), Kind::Heading(2), true);
            let text = ["The Life and Strange Surprizing Adventures of Robinson Crusoe, of York, Mariner", "The Journal", "Copyright belongs to the publisher, and no part of this book may be copied by any means without a letter that says so."];
            rewrite(&mut rt, |i| text.get(i).unwrap_or(&"more").to_string());
            open(&mut rt).go(Place::default());
            settle(&mut rt);
            for width in (900..1440).step_by(20) {
                rt.set_viewport((width as f32, 900.0), 1.0);
                (0..8).for_each(|_| settle(&mut rt));
                let shown: Vec<_> = rt.elements().into_iter().filter(|e| e.text.as_deref().is_some_and(|shown| shown == text[0] || shown == text[1] || shown.starts_with("COPY"))).collect();
                assert_eq!(shown.len(), 3);
                for pair in shown.windows(2) {
                    assert!(pair[0].rect[1] + pair[0].rect[3] <= pair[1].rect[1], "{width}");
                }
                for e in shown {
                    assert!(e.text_size.unwrap()[0] <= e.rect[2] + 0.1, "{width}: {:?} in {:?}", e.text_size, e.rect);
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_toolbar_and_the_contents_follow_a_scroll() {
        let block = |_| Block { kind: Kind::Para, text: "whale ".repeat(66).trim().into(), paragraph: true, ..Block::default() };
        let toc = (0..6).map(|i| crate::book::TocEntry { title: format!("Section {i}"), chapter: 0, block: i * 10, depth: 0 }).collect();
        let book = Book { chapters: [0..60, 0..2000].map(|part| Chapter { title: String::new(), blocks: part.map(block).collect() }).into(), toc, ..Book::default() };
        let (dir, mut rt) = opened("follow", book, Layout::Scroll);
        let App { lib, reader, .. } = &mut rt.state;
        let r = reader.as_mut().unwrap();
        r.go(Place { block: 8, ..Place::default() });
        r.toggle_bookmark(lib.as_ref().unwrap(), 1).unwrap();
        r.go(Place::default());
        r.show_panel(Some(crate::reader::Panel::Contents));
        rt.invalidate();
        settle(&mut rt);
        let shown = |rt: &Runtime<App>| rt.elements().into_iter().filter(|e| e.path.contains("/toolbar") || e.path.contains("/contents")).map(|e| format!("{} {:?} {:?} {:?}", e.path, e.text, e.fill, e.text_style)).collect::<Vec<_>>();
        for step in 0..80 {
            rt.wheel(900.0, 500.0, -90.0);
            (0..4).for_each(|_| { rt.frame(0.2); });
            let before = shown(&rt);
            rt.invalidate();
            rt.frame(0.2);
            assert_eq!(before, shown(&rt), "after {step} steps at {:?}", open(&mut rt).place);
        }
        assert!(open(&mut rt).place.block > 30);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_notes_beside_the_text_do_not_cover_each_other() {
        let (dir, mut rt) = reading("notes", Layout::Scroll);
        rt.set_viewport((1800.0, 900.0), 1.0);
        rewrite(&mut rt, |_| "says that a whale is a large fish ".repeat(12).trim().into());
        let place = |chapter, block, offset| Place { chapter, block, offset };
        let long = "a long note about whales ".repeat(16);
        for (at, note) in [(place(0, 196, 0), "First"), (place(0, 196, 20), "Second"), (place(0, 196, 150), "Third"), (place(0, 197, 0), "Fourth"), (place(0, 199, 0), long.trim()), (place(1, 0, 0), "Last")] {
            show_mark(&mut rt, at, Place { offset: at.offset + 4, ..at }, false);
            open(&mut rt).highlights.last_mut().unwrap().note = note.into();
        }
        let r = open(&mut rt);
        r.marked = None;
        r.go(place(0, 196, 0));
        rt.invalidate();
        settle(&mut rt);
        rt.wheel(900.0, 500.0, -60.0);
        rt.frame(0.2);
        let first = rect(&rt, "text-b0-196")[1];
        let notes: Vec<[f32; 4]> = (1..=6).map(|id| rect(&rt, &format!("note-{id}"))).collect();
        assert!((notes[0][1] - first - 5.0).abs() < 0.5);
        for pair in notes.windows(2) {
            assert!(pair[0][1] + pair[0][3] + 11.0 <= pair[1][1], "{notes:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);

        // Each chapter is shorter than the first note, and one of them has no note.
        let chapter = |_| Chapter { title: String::new(), blocks: vec![Block { kind: Kind::Para, text: "A whale is a large fish.".into(), paragraph: true, ..Block::default() }] };
        let (dir, mut rt) = opened("short", Book { chapters: (0..60).map(chapter).collect(), ..Book::default() }, Layout::Scroll);
        rt.set_viewport((1800.0, 900.0), 1.0);
        for (chapter, note) in [(1, long.trim()), (3, "Second"), (4, "Third")] {
            show_mark(&mut rt, place(chapter, 0, 0), place(chapter, 0, 4), false);
            open(&mut rt).highlights.last_mut().unwrap().note = note.into();
        }
        open(&mut rt).go(place(1, 0, 0));
        rt.invalidate();
        settle(&mut rt);
        let notes: Vec<[f32; 4]> = (1..=3).map(|id| rect(&rt, &format!("note-{id}"))).collect();
        for pair in notes.windows(2) {
            assert!(pair[0][1] + pair[0][3] + 11.0 <= pair[1][1], "{notes:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_list_of_the_side_panel_keeps_its_own_place() {
        let block = |i| Block { kind: Kind::Para, text: format!("Paragraph {i}"), paragraph: true, ..Block::default() };
        let title = |i: usize| format!("Chapter {}: {}", i + 1, "A long name of a chapter ".repeat(1 + i % 4).trim());
        let toc = (0..120).map(|i| crate::book::TocEntry { title: title(i), chapter: 0, block: i, depth: usize::from(i == 1) }).collect();
        let book = Book { chapters: vec![Chapter { title: String::new(), blocks: (0..120).map(block).collect() }], toc, ..Book::default() };
        let (dir, mut rt) = opened("lists", book, Layout::Pages);
        let App { lib, reader, .. } = &mut rt.state;
        let r = reader.as_mut().unwrap();
        for i in 0..40 {
            r.place = Place { block: i * 3, ..Place::default() };
            r.picked = Some(Picked { start: r.place, end: Place { offset: 9, ..r.place }, text: "Paragraph ".repeat(1 + i % 9) });
            r.highlight(lib.as_ref().unwrap(), 1).unwrap();
            let row = lib.as_ref().unwrap().db.add_bookmark(&crate::library::db::Bookmark { book: r.row.id, place: r.place, ..Default::default() }).unwrap();
            r.bookmarks.push(crate::library::db::Bookmark { id: row, place: r.place, label: "A long label ".repeat(1 + i % 4), ..Default::default() });
        }
        r.show_panel(Some(crate::reader::Panel::Contents));
        rt.invalidate();
        rt.frame(0.2);
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some(&title(0))));
        // The first row below the tabs, and its top.
        let first = |rt: &Runtime<App>| {
            let rows = rt.elements().into_iter().filter(|e| !e.exiting && e.key.as_deref().is_some_and(|key| ["toc-", "mark-", "bookmark-"].iter().any(|list| key.starts_with(list))) && e.rect[1] + e.rect[3] > 112.0);
            rows.min_by(|a, b| a.rect[1].total_cmp(&b.rect[1])).map(|e| (e.path, e.rect[1])).unwrap()
        };
        let mut left = Vec::new();
        for (tab, dy) in [("tab-contents", -1500.0), ("tab-highlights", -700.0), ("tab-bookmarks", -400.0)] {
            tap(&mut rt, tab);
            let start = first(&rt);
            assert!(start.1 >= 111.0, "{tab} opens at {start:?}");
            rt.wheel(160.0, 500.0, dy);
            (0..4).for_each(|_| { rt.frame(0.2); });
            assert_ne!(first(&rt).0, start.0);
            left.push((tab, first(&rt)));
        }
        for (tab, (row, _)) in left.iter().chain(&left) {
            tap(&mut rt, tab);
            assert_eq!(&first(&rt).0, row, "{tab}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The texts of the elements with this in their path.
    fn texts(rt: &Runtime<App>, path: &str) -> Vec<String> {
        rt.elements().into_iter().filter(|e| !e.exiting && e.path.contains(path)).filter_map(|e| e.text).collect()
    }

    #[test]
    fn a_number_is_one_time_in_the_contents() {
        let block = |i| Block { kind: Kind::Para, text: format!("Paragraph {i}"), paragraph: true, ..Block::default() };
        let rows = |titles: &[&str]| {
            let toc = titles.iter().enumerate().map(|(i, title)| crate::book::TocEntry { title: title.to_string(), chapter: 0, block: i, depth: 0 }).collect();
            let book = Book { chapters: vec![Chapter { title: String::new(), blocks: (0..100).map(block).collect() }], toc, ..Book::default() };
            let (dir, mut rt) = opened("numbers", book, Layout::Pages);
            open(&mut rt).show_panel(Some(crate::reader::Panel::Contents));
            rt.invalidate();
            rt.frame(0.2);
            let rows: Vec<Vec<String>> = (0..titles.len()).map(|i| texts(&rt, &format!("/toc-{i}/"))).collect();
            let _ = std::fs::remove_dir_all(&dir);
            rows
        };
        assert_eq!(rows(&["1", "Chapter 2", "III."]), [["1", "1"], ["Chapter 2", "1"], ["III.", "1"]]);
        assert_eq!(rows(&["Prologue", "1", "2. The Storm"]), [["", "Prologue", "1"], ["", "1", "1"], ["2", "The Storm", "1"]]);
    }

    #[test]
    fn the_lists_of_the_side_panel_show_the_same_page() {
        let block = |i| Block { kind: Kind::Para, text: format!("Paragraph {i} {}", "says that a whale is a large fish ".repeat(6)), paragraph: true, ..Block::default() };
        let part = |_| Chapter { title: String::new(), blocks: (0..60).map(block).collect() };
        let toc = vec![crate::book::TocEntry { title: "Whales".into(), chapter: 5, block: 0, depth: 0 }];
        for layout in [Layout::Pages, Layout::Scroll] {
            let book = Book { chapters: (0..6).map(part).collect(), toc: toc.clone(), ..Book::default() };
            let (dir, mut rt) = opened("pages", book, layout);
            let start = Place { chapter: 5, ..Place::default() };
            open(&mut rt).go(start);
            settle(&mut rt);
            let App { lib, reader, .. } = &mut rt.state;
            reader.as_mut().unwrap().toggle_bookmark(lib.as_ref().unwrap(), 1).unwrap();
            show_mark(&mut rt, start, Place { offset: 9, ..start }, false);
            let stored = open(&mut rt).bookmarks[0].page as usize;
            for (panel, size) in [(crate::reader::Panel::Highlights, 24.0), (crate::reader::Panel::Bookmarks, 25.0), (crate::reader::Panel::Contents, 26.0)] {
                let r = open(&mut rt);
                r.show_panel(Some(panel));
                r.look.size = size;
                r.retype();
                rt.update(|s, tx| assert!(s.reader.as_mut().unwrap().tick(0.0, tx), "{panel:?}"));
                (0..60).for_each(|_| settle(&mut rt));
                let page = open(&mut rt).page_number(start);
                assert!(page > stored + 10, "{page} {stored}");
                let (list, words) = match panel {
                    crate::reader::Panel::Highlights => ("/marked/", format!("Whales · page {page}")),
                    crate::reader::Panel::Bookmarks => ("/bookmarks/", format!("Page {page} · ")),
                    _ => ("/contents/", page.to_string()),
                };
                let shown = texts(&rt, list);
                assert!(shown.iter().any(|text| text.starts_with(&words)), "{words}: {shown:?}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn edit_note_in_the_side_panel_takes_the_keys() {
        for layout in [Layout::Pages, Layout::Scroll] {
            let (dir, mut rt) = reading("edit", layout);
            rewrite(&mut rt, |_| "says that a whale is a large fish ".repeat(18));
            open(&mut rt).show_panel(Some(crate::reader::Panel::Highlights));
            settle(&mut rt);
            let r = open(&mut rt);
            let (column, height) = (r.column(0), r.spread().height);
            let page = |block: usize, offset: usize| column.page_of(block, offset, 29.0, height);
            let block = (0..60).find(|&block| page(block, 0) % 2 == 1 && page(block, 600) == page(block, 0) + 1).unwrap();
            let place = |chapter, block, offset| Place { chapter, block, offset };
            // The first mark goes on after its spread. The others are of an older version, which made one mark for two chapters
            // and read more text.
            for (start, end) in [(place(0, block, 0), place(0, block, 600)), (place(0, 199, 0), place(1, 0, 10)), (place(1, 40, 0), place(1, 40, 10))] {
                show_mark(&mut rt, Place::default(), place(0, 0, 5), false);
                let r = open(&mut rt);
                let id = r.marked.take().unwrap();
                let mark = r.highlights.iter_mut().find(|mark| mark.id == id).unwrap();
                (mark.start, mark.end) = (start, end);
                r.go(place(0, 100, 0));
                settle(&mut rt);
                let (x, y) = rt.find(&format!("mark-{id}")).unwrap();
                rt.secondary_down(x, y);
                rt.secondary_up(x, y);
                rt.frame(0.02);
                rt.resolve_popup(Some("note")).unwrap();
                (0..3).for_each(|_| settle(&mut rt));
                let before = open(&mut rt).place;
                for typed in ["h", " ", "x"] {
                    press(&mut rt, Key::Text(typed.into()), false);
                }
                let r = open(&mut rt);
                assert_eq!((r.note.as_ref().unwrap().edit.text.as_str(), r.place), ("h x", before), "{layout:?}");
                let [_, y, _, h] = rect(&rt, "note-field");
                assert!(y >= 52.0 && y + h <= 900.0, "{layout:?} {y}");
                open(&mut rt).go(place(1, 0, 0));
                settle(&mut rt);
                assert_eq!(rt.find("note-field").is_some(), end.chapter == 1, "{layout:?}");
                open(&mut rt).note = None;
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_search_panel_tells_what_it_found() {
        let (dir, mut rt) = reading("told", Layout::Scroll);
        rewrite(&mut rt, |i| if i < 200 { "a whale and a whale".into() } else { "three whales, a whale, a whale and a sea".into() });
        press(&mut rt, Key::Command('f'), false);
        let ask = "Press Return to search.";
        for (words, answer) in [("w", "First 300 of 409 places"), ("sea", "3 places"), ("seal", "Nothing found."), ("three whale", "3 places"), (" ", ask)] {
            open(&mut rt).find.text = words.into();
            for told in [ask, answer] {
                rt.invalidate();
                rt.frame(0.2);
                assert_eq!(texts(&rt, "/found-head/").last().unwrap(), told, "{words}");
                press(&mut rt, Key::Enter, false);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_band_goes_to_the_place_that_the_user_opens() {
        let (dir, mut rt) = reading("band", Layout::Scroll);
        rewrite(&mut rt, |i| if i % 50 == 3 { "a sea, a whale and a sea".into() } else { "a large fish".into() });
        press(&mut rt, Key::Command('f'), false);
        let bands = |rt: &Runtime<App>| rt.elements().into_iter().filter(|e| e.role == "mark" && e.path.contains("/rows/")).map(|e| (e.path.split("/b0-").nth(1).unwrap().split('/').next().unwrap().to_string(), e.text.unwrap_or_default())).collect::<Vec<_>>();
        let search = |rt: &mut Runtime<App>, words: &str| {
            open(rt).find.text = words.into();
            press(rt, Key::Enter, false);
        };
        search(&mut rt, "sea");
        let mut across = Vec::new();
        for (row, block) in [(0, "3"), (1, "3"), (2, "53")] {
            tap(&mut rt, &format!("found-{row}"));
            settle(&mut rt);
            assert_eq!(bands(&rt), [(block.to_string(), "sea".to_string())]);
            across.push(open(&mut rt).sought.as_ref().unwrap().words[0].start);
            tap(&mut rt, "find");
        }
        assert_eq!(across, [2, 21, 2]);
        search(&mut rt, "sea");
        assert_eq!(bands(&rt).len(), 1);
        search(&mut rt, "whale");
        assert!(bands(&rt).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_text_stays_when_its_layout_does_not_change() {
        let (dir, mut rt) = reading("paper", Layout::Scroll);
        settle(&mut rt);
        for dy in [-900.0, 300.0] {
            rt.wheel(700.0, 500.0, dy);
            (0..4).for_each(|_| { rt.frame(0.2); });
        }
        open(&mut rt).appearance = true;
        rt.invalidate();
        rt.frame(0.2);
        let block = open(&mut rt).place.block;
        let top = |rt: &Runtime<App>| rect(rt, &format!("text-b0-{block}"))[1];
        let before = top(&rt);
        for (key, stays) in [("Dusk", true), ("Literata", true), ("Auto-scroll", true), ("Inter", false)] {
            tap(&mut rt, key);
            settle(&mut rt);
            assert_eq!((top(&rt) - before).abs() < 0.5, stays, "{key}");
        }
        assert_eq!(open(&mut rt).look.paper, crate::reader::Paper::Dusk);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
