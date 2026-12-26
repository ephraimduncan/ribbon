use crate::actions;
use crate::reader::{Layout, Panel, view};
use crate::state::{App, Nav, Screen};
use rune::{Key, KeyEvent, Tx};

pub fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if zoom(s, event) {
        return true;
    }
    if s.sheet.is_some() {
        return false;
    }
    if s.find.is_some() {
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
    if matches!(event.key, Key::Up | Key::Down) && event.mods == Default::default() {
        if r.note.is_some() || r.zoomed.is_some() {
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
    let space = matches!(&event.key, Key::Text(t) if t == " ");
    if r.look.layout == Layout::AutoScroll && (r.auto || space) {
        r.auto = space && !r.auto;
        tx.request_poll();
        return true;
    }
    let paged = r.look.pages();
    match &event.key {
        Key::Escape if r.zoomed.take().is_some() => {}
        Key::Escape if r.note.take().is_some() || r.picked.take().is_some() || r.marked.take().is_some() || r.bible.picked.take().is_some() => tx.clear_text_selection(),
        Key::Escape if r.bible.index.take().is_some() => {}
        Key::Escape if r.appearance => r.appearance = false,
        Key::Escape if r.panel.is_some() => {
            r.panel = None;
            r.retype();
        }
        Key::Escape if r.bible.open => crate::bible::view::toggle(s, tx),
        Key::Escape if r.zen => view::toggle_zen(s, tx),
        Key::Escape => view::close(s, tx),
        Key::Command('z') => {
            if let Some(lib) = &s.lib {
                r.undo(lib);
            }
        }
        Key::Command('[') => view::go_back(s, tx),
        Key::Command('d') => view::bookmark(s, tx),
        Key::Command('f') if event.mods.shift => view::toggle_zen(s, tx),
        Key::Command('f') => {
            r.panel = Some(Panel::Search);
            r.retype();
        }
        Key::Right | Key::PageDown if paged => view::turn(s, true, tx),
        Key::Left | Key::PageUp if paged => view::turn(s, false, tx),
        _ if space && paged => view::turn(s, !event.mods.shift, tx),
        _ => return false,
    }
    true
}
