use super::flow::{Column, LABEL_GAP, Laid, Shape, label_style, link_target};
use super::lines::Face;
use super::{BAR_HEIGHT, BODY_TOP, Bar, Font, HEAD, Layout, NoteDraft, Panel, Paper, Reader, SCROLL_TOP, SIDE, SIZES, Sought, Step, html_between, parse_key, selected, slices_between};
use crate::bible;
use crate::book::Kind;
use crate::book::html::Align as Side;
use crate::hash::{FastHasher, FastMap};
use crate::library::Library;
use crate::library::db::{Highlight, Pen, Place, Stroke, Tint};
use crate::state::{App, Screen, Sheet};
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face, family, italic, old_style, small_caps, tabular, tracked};
use crate::ui;
use rune::memo::memo;
use rune::shape::{Area, FillRule, Path};
use rune::{Align, Current, Cursor, Cx, Drag, El, GrowthSpec, Key, Link, LinkPaint, PopupItem, PopupMenu, ScrollPos, ScrollSpec, Shape as Drawing, Side as Edge, Span, SurfaceFit, TextEdit, TextHighlight, TextStyle, Tx, canvas, col, el, rich, row, text};
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

pub fn block_key(prefix: &str, chapter: usize, block: usize) -> String {
    format!("{prefix}b{chapter}-{block}")
}

pub(crate) fn act(s: &mut App, f: impl FnOnce(&mut Reader, &Library, i64)) {
    let now = s.time();
    if let (Some(lib), Some(reader)) = (&s.lib, &mut s.reader) {
        f(reader, lib, now);
    }
}

/// Runs a change that writes to the library, and tells the user when the write fails.
pub(crate) fn keep(s: &mut App, f: impl FnOnce(&mut Reader, &Library, i64) -> rusqlite::Result<()>) {
    let mut kept = Ok(());
    act(s, |r, lib, now| kept = f(r, lib, now));
    if let Err(e) = kept {
        s.notice = Some(not_kept(&e));
    }
}

fn not_kept(e: &rusqlite::Error) -> String {
    format!("Ribbon could not write to the library: {e}. Make sure that its disk is connected and has free space.")
}

/// Saves the place, and the note that the user writes at this time.
pub fn keep_place(s: &mut App) {
    keep(s, |r, lib, now| {
        let note = r.save_note(lib);
        r.save(lib, now).and(note)
    });
}

fn restyle(s: &mut App, f: impl FnOnce(&mut Reader)) {
    act(s, |r, lib, _| {
        let before = r.ty();
        f(r);
        // The text stays where it is when its layout does not change.
        if r.ty() != before {
            r.retype();
            r.jump = Some(r.place);
        }
        r.save_look(lib);
    });
}

/// Goes back to the library. A note that could not be saved keeps the book open, so that its text is not lost.
pub fn close(s: &mut App, tx: &mut Tx) {
    keep_place(s);
    if s.reader.as_ref().is_some_and(|r| r.note.is_some()) {
        return;
    }
    if s.reader.take().is_some_and(|r| r.zen.get()) {
        tx.set_full_screen(false);
    }
    s.screen = Screen::Library;
    s.refresh();
}

pub fn toggle_zen(s: &mut App, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    let zen = !r.zen.get();
    r.zen.set(zen);
    if zen {
        (r.panel, r.appearance, r.bar) = (None, false, Bar::Hidden);
        r.retype();
    }
    tx.set_full_screen(zen);
}

pub fn turn(s: &mut App, forward: bool, tx: &mut Tx) {
    // A page turn cuts straight to the next spread instead of stacking crossfading pages.
    tx.instant();
    keep(s, |r, lib, now| {
        r.turn(forward);
        r.save(lib, now)
    });
}

/// Opens the search panel with the cursor in its field, also when the list of places is scrolled.
pub fn find(s: &mut App, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    r.show_panel(Some(Panel::Search));
    tx.scroll_key_to("found-head", 0.0);
    tx.focus_when_shown("find", false);
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let Some(r) = &s.reader else { return el() };
    // The user can also leave full screen with the controls of the system.
    let full = cx.is_full_screen();
    if r.full.replace(full) && !full {
        r.zen.set(false);
    }
    r.next_round();
    cx.mark_texts(r.reach.marks.iter().cloned());
    let p = r.look.palette();
    let page = if r.look.pages() { paged(r, &p) } else { scrolled(r, &p) };
    let mut window = el().key("reader").w_full().h_full().fill(p.wall).child(page)
        .on_layout(|s: &mut App, [_, _, w, h]| {
            if let Some(r) = &mut s.reader {
                r.window.set((w, h));
                if r.bible.open && r.narrow() {
                    r.panel = None;
                }
                r.retype();
            }
        })
        .on_pointer_move_local(|s: &mut App, at, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            let before = r.bar;
            let left = if r.panel.is_some() { SIDE } else { 0.0 };
            let middle = left + (r.room() - r.bible_width()) / 2.0;
            let crossed = r.reach.over(r.spread().pages == 2 && at.x > middle);
            if at.y <= BAR_HEIGHT {
                r.show_bar();
            } else {
                r.leave_bar(tx.clock(), tx);
            }
            if r.bar == before && !crossed {
                tx.live_only();
            }
        });
    if r.bar_shown() {
        window = window.child(toolbar(r, &p));
    }
    if r.appearance {
        window = window.child(appearance(r, &p));
    }
    if let Some(name) = &r.zoomed {
        window = window.child(zoomed(r, &p, name));
    }
    window
}

fn zoomed(r: &Reader, p: &Palette, name: &str) -> El {
    let (window_w, window_h) = r.window.get();
    let (w, h) = r.picture_size(name).unwrap_or((1.0, 1.0));
    let scale = ((window_w - 48.0).max(1.0) / w.max(1.0)).min((window_h - 48.0).max(1.0) / h.max(1.0)).min(2.0);
    let (w, h) = ((w * scale).round().max(1.0), (h * scale).round().max(1.0));
    let picture = match r.picture(name, w) {
        Some(pixels) => el().size(w, h).pixels_fit(&pixels, SurfaceFit::Fill),
        None => no_picture(w, h, p),
    };
    row().key("zoomed").role("button").label("Close the picture").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().fill(p.wall.alpha(0.97))
        .child(picture)
        .transition(rune::Transition::opacity())
        .transition_motion(rune::Curve::tween(0.15, rune::Easing::EASE_OUT), rune::Curve::tween(0.12, rune::Easing::EASE_OUT))
        .on_wheel(|_: &mut App, _, tx: &mut Tx| {
            tx.live_only();
            true
        })
        .on_press(|s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.zoomed = None;
            }
        })
}

fn no_picture(w: f32, h: f32, p: &Palette) -> El {
    row().min_w(w).h(h).center().child(text("Ribbon cannot show this picture.").font(face(13.0, 400.0, 19.0)).color(p.label))
}

fn toolbar(r: &Reader, p: &Palette) -> El {
    let back = row().key("back").role("button").h(28.0).gap(4.0).center_y().child(ui::back_arrow(p.ink)).child(ui::label("Library", p)).on_press_tx(close);
    let return_to = r.back.map(|back| ui::word("go-back", &format!("Back to page {}", r.page_number(back.from)), false, p).on_press_tx(go_back));
    let contents = matches!(r.panel, Some(Panel::Contents | Panel::Bookmarks | Panel::Highlights));
    let search = r.panel == Some(Panel::Search);
    let bookmarked = r.bookmark_here().is_some();
    let tools = row().grow(1.0).justify_end().center_y()
        .child(ui::word("tool-contents", "Contents", contents, p).checked(contents).on_press(move |s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.show_panel((!contents).then_some(Panel::Contents));
                r.appearance = false;
            }
        }))
        .child(ui::word("tool-search", "Search", search, p).checked(search).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            if !search {
                find(s, tx);
            }
            if let Some(r) = &mut s.reader {
                if search {
                    r.show_panel(None);
                }
                r.appearance = false;
            }
        }))
        .child(ui::word("tool-bookmark", "Bookmark", bookmarked, p).checked(bookmarked).on_press(|s: &mut App| keep(s, |r, lib, now| r.toggle_bookmark(lib, now))))
        .children(r.bible.on.then(|| ui::word("tool-bible", "Bible", r.bible.open, p).checked(r.bible.open).on_press_tx(bible::view::toggle)))
        .child(ui::word("tool-stats", "Statistics", false, p).on_press(|s: &mut App| {
            keep(s, |r, lib, now| {
                r.pause();
                r.save(lib, now)
            });
            s.refresh();
            s.sheet = s.reader.as_ref().map(|r| Sheet::Stats(r.row.id));
        }))
        .child(ui::word("tool-zen", "Zen", r.zen.get(), p).checked(r.zen.get()).on_press_tx(toggle_zen))
        .child(ui::word("tool-look", "Aa", r.appearance, p).checked(r.appearance).on_press(|s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.appearance = !r.appearance;
            }
        }));
    let title = row().px(12.0).gap(8.0).center_y().shrink()
        .child(text(&r.row.title).font(face(13.0, 500.0, 16.0)).color(p.ink).truncate())
        .child(text(r.label_at(r.place)).font(face(13.0, 400.0, 16.0)).color(p.label).truncate());
    row().key("toolbar").absolute(0.0, 0.0).w_full().h(BAR_HEIGHT).pl(20.0).pr(12.0).center_y().fill(p.wall).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline).window_drag()
        .child(row().grow(1.0).gap(20.0).center_y().child(el().w(52.0)).child(back).children(return_to))
        .child(title)
        .child(tools)
}

pub(crate) fn running_head(s: impl Into<String>, p: &Palette) -> El {
    text(s).font(label_style()).color(p.label)
}

fn paged(r: &Reader, p: &Palette) -> El {
    let spread = r.spread();
    let chapter = r.place.chapter;
    let column = r.column(chapter);
    let first = r.local_page(r.place);
    let (before, _) = r.page_counts(chapter);
    let two = spread.pages == 2;
    let name = r.toc_at(r.place).and_then(|i| r.toc_parsed.get(i)).map(|(_, name)| name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| r.label_at(r.place));
    let mut heads = row().h(HEAD).px(spread.margin).gap(spread.gap).items_end().opacity(if r.bar_shown() || r.zen.get() { 0.0 } else { 1.0 })
        .child(running_head(&r.row.title, p).w(spread.column).truncate());
    let mut numbers = row().grow(1.0).min_h(0.0).px(spread.margin).pt(28.0).gap(spread.gap).opacity(if r.zen.get() { 0.0 } else { 1.0 })
        .child(text((before + first + 1).to_string()).font(old_style(face(13.0, 400.0, 16.0))).color(p.label).w(spread.column));
    let mut pages = selectable(row(), r).h(spread.height + BODY_TOP).px(spread.margin).pt(BODY_TOP).gap(spread.gap).child(page(r, p, &column, chapter, first, "left-"));
    if two {
        heads = heads.child(running_head(name, p).w(spread.column).align(Align::End).truncate());
        let shown = first + 1 < column.pages(spread.height);
        numbers = numbers.child(text(if shown { (before + first + 2).to_string() } else { String::new() }).font(old_style(face(13.0, 400.0, 16.0))).color(p.label).w(spread.column).align(Align::End));
        pages = pages.child(page(r, p, &column, chapter, first + 1, "right-"));
    }
    let edge = |key: &'static str, forward: bool| {
        let strip = el().key(key).role("button").label(if forward { "Next page" } else { "Previous page" }).w(spread.margin).h(spread.height).on_press_tx(move |s: &mut App, tx: &mut Tx| turn(s, forward, tx));
        if forward { strip.pin(None, Some(HEAD + BODY_TOP), Some(0.0), None) } else { strip.absolute(0.0, HEAD + BODY_TOP) }
    };
    let mut sheet = col().key("spread").grow(1.0).min_w(0.0).h_full().child(heads).child(pages.offset(r.swipe, 0.0)).child(numbers)
        .child(edge("previous", false))
        .child(edge("next", true))
        .on_wheel(|s: &mut App, wheel, tx: &mut Tx| swipe(s, wheel, tx));
    if r.bookmark_here().is_some() {
        static RIBBON: OnceLock<Area> = OnceLock::new();
        let area = RIBBON.get_or_init(|| Area::new(&Path::from_svg("M0 0h14v52l-7-6-7 6z"), FillRule::NonZero));
        let ribbon = Drawing::new().view_box(14.0, 52.0).fill_area(area, theme::ribbon());
        sheet = sheet.child(canvas(ribbon).key("bookmark").size(14.0, 52.0).pin(None, Some(0.0), Some(110.0), None));
    }
    if r.panel.is_none() && !r.bible.open {
        return sheet;
    }
    row().w_full().h_full().children(r.panel.map(|_| side_panel(r, p))).child(sheet).children(r.bible.open.then(|| bible::view::pane(r, p)))
}

fn swipe(s: &mut App, wheel: rune::WheelEvent, tx: &mut Tx) -> bool {
    let Some(r) = &mut s.reader else { return false };
    if wheel.momentum && r.flicked {
        tx.live_only();
        return true;
    }
    r.flicked = false;
    if wheel.phase == rune::GesturePhase::Began {
        (r.gesture, r.swipe) = (true, 0.0);
    }
    let (dx, dy) = (wheel.dx, wheel.dy);
    let width = r.window.get().0;
    match wheel.phase {
        rune::GesturePhase::Ended => {
            r.gesture = false;
            let pulled = std::mem::take(&mut r.swipe);
            if pulled.abs() > width * 0.25 {
                r.flicked = true;
                turn(s, pulled < 0.0, tx);
            }
            true
        }
        _ => {
            if r.gesture && (dx.abs() > dy.abs() || r.swipe != 0.0) {
                r.swipe += dx;
            }
            // Rune gives the end of a gesture only to the element that took all of it.
            r.gesture
        }
    }
}

fn page(r: &Reader, p: &Palette, column: &Column, chapter: usize, number: usize, prefix: &'static str) -> El {
    let spread = r.spread();
    let line = r.look.line();
    let top = number as f32 * spread.height;
    let bottom = top + spread.height;
    let first_block = column.tops.partition_point(|&y| y <= top).saturating_sub(1);
    // Text that is aside is out of its frame, so Rune does not find it, but its words stay selected.
    let lines = |prefix: &str, aside: bool| {
        let mut frame = el().w(spread.column).h(if aside { 1.0 } else { spread.height }).clip_soft(0.0);
        if r.reach.both {
            frame = frame.instant_changes();
        }
        for i in first_block..column.blocks.len() {
            let y = column.tops[i];
            if y >= bottom {
                break;
            }
            let laid = &column.blocks[i];
            if y + laid.height > top {
                let shown = block(r, p, chapter, i, laid, block_key(prefix, chapter, i));
                let place = |y: f32| if aside { spread.height } else { y };
                frame = frame.child(match laid.part(top - y, bottom - y, line) {
                    Some((at, height, before)) => el().key(format!("{prefix}part-{i}")).w(spread.column).h(height).clip_soft(0.0).child(shown.absolute(0.0, -before)).absolute(0.0, place(y - top + at)),
                    None => shown.absolute(0.0, place(y - top)),
                });
            }
        }
        frame
    };
    let mut leaf = el().key(format!("{prefix}page")).w(spread.column).h(spread.height).selection_group(!r.reach.both);
    leaf = if r.reach.copied() == Some(prefix) {
        leaf.child(lines(prefix, true).key("lines")).child(lines("copy-", false).key("copy").absolute(0.0, 0.0).selection_group(true))
    } else {
        leaf.child(lines(prefix, false).key("lines"))
    };
    leaf.children(floating(r, |start, end| {
        if !(start.chapter..=end.chapter).contains(&chapter) {
            return None;
        }
        let page_of = |y: f32| ((y + 0.5) / spread.height) as usize;
        let last_shown = number - number % spread.pages + spread.pages - 1;
        let from = if start.chapter == chapter { column.line_at(start, line)? } else { 0.0 };
        let to = if end.chapter == chapter { column.line_at(end, line)? } else { column.last };
        // The words can go on after this spread. Then the menu is below its last page.
        let here = page_of(from) <= number && page_of(to).min(last_shown).min(column.pages(spread.height) - 1) == number;
        here.then(|| ((to + line).min(bottom) - top, false))
    }))
}

fn selectable(e: El, r: &Reader) -> El {
    let (book, flow, middle) = (r.book.clone(), r.flow.clone(), r.middle());
    let (same_book, same_flow) = (book.clone(), flow.clone());
    // The page shows the first words of a chapter in capitals, so a copy takes the text of the book.
    e.selection_group(true)
        .selection_copy(move |selection| selected(&book, &flow.borrow(), middle, selection).map(|(start, end)| slices_between(&book, start, end).map(|(b, range)| b.text[range].replace('\u{a0}', " ")).collect::<Vec<_>>().join("\n")))
        .selection_copy_html(move |selection| selected(&same_book, &same_flow.borrow(), middle, selection).map(|(start, end)| html_between(&same_book, start, end)))
        .on_selection_change(|s: &mut App, change, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            let crossed = r.reach.follow(change);
            let picked = if change.dragging() { None } else { change.selection().and_then(|sel| r.pick(sel)) };
            if picked == r.picked {
                if change.dragging() && !crossed {
                    tx.live_only();
                }
            } else {
                r.picked = picked;
                if r.picked.is_some() {
                    r.marked = None;
                    keep(s, |r, lib, _| r.save_note(lib));
                }
            }
        })
}

/// The menu or the note field of the marked or selected words. `last` gives the bottom of their last line in the element
/// that shows the menu, and tells if the line stays in the view when it is outside.
fn floating(r: &Reader, last: impl Fn(Place, Place) -> Option<(f32, bool)>) -> Vec<El> {
    let mark = r.note.as_ref().map(|draft| draft.highlight).or(r.marked).and_then(|id| r.highlights.iter().find(|h| h.id == id));
    let Some((start, end)) = mark.map(|mark| (mark.start, mark.end)).or(r.picked.as_ref().map(|picked| (picked.start, picked.end))) else { return Vec::new() };
    // A mark of an older version of Ribbon can be after the end of the text.
    let (start, end) = (r.clamp_place(start), r.clamp_place(end));
    let Some((bottom, held)) = last(start, Place { offset: end.offset.saturating_sub(1), ..end }) else { return Vec::new() };
    let menu = match &r.note {
        Some(draft) if mark.is_some() => note_field(draft),
        _ => pen_menu(r, mark),
    };
    let (width, line) = (r.spread().column, r.look.line());
    let words = el().key("last-line").absolute(0.0, bottom - line).size(if held { 0.0 } else { width }, line);
    // Rune keeps an element beside its anchor in the view, but not one below it.
    let shown = held.then(|| el().key("shown-line").size(width, line).anchored("last-line", Edge::Right, Align::Start, 0.0).anchored_in("rows"));
    // The rows go on above the page, so the menu leaves the page with its words.
    let menu = row().anchored(if held { "shown-line" } else { "last-line" }, Edge::Bottom, Align::Center, 2.0).anchored_in("rows").raise().child(menu);
    [words].into_iter().chain(shown).chain([menu]).collect()
}

fn pen_menu(r: &Reader, mark: Option<&Highlight>) -> El {
    let on = mark.map(|mark| mark.id);
    let (tint, stroke) = mark.map_or(r.pen, |mark| (mark.tint, mark.stroke));
    let colours = Tint::ALL.into_iter().map(|t| {
        tint_dot(t, (tint, stroke))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                keep(s, |r, lib, now| {
                    r.set_pen(lib, (t, stroke));
                    match on {
                        Some(id) => r.repen(lib, id, (t, stroke)),
                        None => r.highlight(lib, now).map(drop),
                    }
                });
                if on.is_none() {
                    drop_selection(s, tx);
                }
            })
    });
    let strokes = Stroke::ALL.into_iter().map(|st| {
        stroke_letter(st, (tint, stroke)).on_press(move |s: &mut App| {
            keep(s, |r, lib, _| {
                r.set_pen(lib, (tint, st));
                on.map_or(Ok(()), |id| r.repen(lib, id, (tint, st)))
            })
        })
    });
    let bar = ui::floating_bar(if on.is_some() { "highlight-menu" } else { "selection-menu" })
        .child(row().key("tints").role("group").px(4.0).children(colours))
        .child(bar_rule())
        .child(row().key("strokes").role("radiogroup").gap(2.0).children(strokes))
        .child(bar_rule());
    let Some(mark) = mark else {
        let passage = r.picked.as_ref().filter(|_| r.bible.on).and_then(|picked| bible::reference::find(&picked.text));
        let under: Vec<i64> = r.picked.iter().flat_map(|picked| r.highlights.iter().filter(move |h| h.start < picked.end && picked.start < h.end)).map(|h| h.id).collect();
        return bar.keeps_text_selection()
            .child(ui::bar_item("menu-note", "Add note").on_press_tx(|s: &mut App, tx: &mut Tx| {
                keep(s, |r, lib, now| {
                    r.note = r.highlight(lib, now)?.map(|highlight| NoteDraft { highlight, edit: TextEdit::new("") });
                    Ok(())
                });
                drop_selection(s, tx);
                if s.reader.as_ref().is_some_and(|r| r.note.is_some()) {
                    tx.focus("note", false);
                }
            }))
            .child(ui::bar_item("menu-copy", "Copy").on_press_tx(|s: &mut App, tx: &mut Tx| {
                if let Some(picked) = s.reader.as_mut().and_then(|r| r.picked.take()) {
                    tx.copy(picked.text);
                }
                tx.clear_text_selection();
            }))
            .child(ui::bar_item("menu-look-up", "Look up").on_press_tx(|s: &mut App, tx: &mut Tx| {
                if let Some(picked) = s.reader.as_mut().and_then(|r| r.picked.take())
                    && let Err(e) = look_up(&picked.text, tx)
                {
                    s.notice = Some(format!("Ribbon could not look up these words: {e}."));
                }
                tx.clear_text_selection();
            }))
            .children((!under.is_empty()).then(|| ui::bar_item("menu-remove", "Remove highlight").on_press_tx(move |s: &mut App, tx: &mut Tx| {
                keep(s, |r, lib, _| {
                    r.remove_highlights(lib, &under)?;
                    r.picked = None;
                    Ok(())
                });
                drop_selection(s, tx);
            })))
            .children(passage.map(|passage| {
                let item = ui::bar_item("menu-bible", &format!("Open {}", passage.label())).on_press_tx(move |s: &mut App, tx: &mut Tx| bible::view::open(s, passage.clone(), tx));
                row().center_y().child(bar_rule()).child(item)
            }));
    };
    let (id, words, note) = (mark.id, mark.text.clone(), mark.note.clone());
    bar.child(ui::bar_item("menu-note", if note.is_empty() { "Add note" } else { "Edit note" }).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            if let Some(r) = &mut s.reader {
                r.marked = None;
                r.note = Some(NoteDraft { highlight: id, edit: TextEdit::new(note.clone()) });
            }
            tx.focus("note", false);
        }))
        .child(ui::bar_item("menu-copy", "Copy").on_press_tx(move |s: &mut App, tx: &mut Tx| {
            tx.copy(words.clone());
            if let Some(r) = &mut s.reader {
                r.marked = None;
            }
        }))
        .child(ui::bar_item("menu-remove", "Remove").on_press(move |s: &mut App| keep(s, |r, lib, _| r.remove_highlights(lib, &[id]))))
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            let outside = at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h;
            match s.reader.as_mut().filter(|_| outside) {
                Some(r) => r.marked = None,
                None => tx.live_only(),
            }
        })
}

/// Takes the selection away when its words are marked. After a failed write it stays, so that the user can try again.
fn drop_selection(s: &App, tx: &mut Tx) {
    if s.reader.as_ref().is_none_or(|r| r.picked.is_none()) {
        tx.clear_text_selection();
    }
}

pub(crate) fn tint_dot(tint: Tint, pen: Pen) -> El {
    let day = Palette::day();
    let mut dot = el().size(16.0, 16.0).radius(8.0).fill(theme::tint(tint).0);
    if tint == pen.0 {
        dot = dot.box_shadow(theme::ring(2.0, day.ink)).box_shadow(theme::ring(3.5, day.wall));
    }
    ui::pressable(row().key(format!("tint-{}", tint.name())).role("button").label(format!("{} in {}", pen.1.name(), tint.name().to_lowercase())).checked(tint == pen.0).size(26.0, 28.0).center().radius(5.0).child(dot))
}

pub(crate) fn stroke_letter(stroke: Stroke, pen: Pen) -> El {
    let day = Palette::day();
    let chosen = theme::rgb(0x3A3A3A);
    let (band, line) = theme::tint(pen.0);
    let letter = rich("A", if stroke == Stroke::Underline { vec![Span::new(0, 1).underline(line)] } else { Vec::new() }).font(face(14.0, 600.0, 18.0)).color(day.wall);
    let letter = match stroke {
        Stroke::Marker => letter.text_highlights([TextHighlight::new(0..1, band).radius(3.0).pad(3.0).vpad(0.0).color(day.ink)]),
        Stroke::Underline => letter,
        Stroke::Strike => letter.strike(0, 1, Some(line)),
    };
    let item = row().key(format!("stroke-{}", stroke.name())).role("radio").label(stroke.name()).checked(stroke == pen.1).size(28.0, 28.0).center().radius(5.0).hover_fill(chosen).child(letter);
    ui::pressable(if stroke == pen.1 { item.fill(chosen) } else { item })
}

pub(crate) fn bar_rule() -> El {
    el().w(1.0).h(16.0).mx(5.0).fill(theme::rgb(0x4A4A4A))
}

fn look_up(words: &str, tx: &mut Tx) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return tx.open_url(&format!("https://en.wiktionary.org/wiki/{}", asked(words, "_"))).map_err(|e| e.to_string());
    }
    let mut open = std::process::Command::new("open").arg(format!("dict://{}", asked(words, "%20"))).spawn().map_err(|e| e.to_string())?;
    std::thread::spawn(move || open.wait());
    Ok(())
}

/// The first words of a selection for an address, without the marks around them.
fn asked(words: &str, space: &str) -> String {
    let marks = |c: char| "?!,.;:…\"'“”‘’„‚«»()[]—–-".contains(c);
    let words: Vec<&str> = words.split_whitespace().take(6).collect();
    let line = words.join(" ");
    let named = Some(line.trim_matches(|c| c == ' ' || marks(c))).filter(|named| !named.is_empty()).unwrap_or(&line);
    let mut out = String::new();
    for byte in named.bytes() {
        match byte {
            b' ' => out.push_str(space),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn note_field(draft: &NoteDraft) -> El {
    let day = Palette::day();
    let input = rune::text_input(&draft.edit, face(13.0, 400.0, 16.0)).key("note").label("Note").placeholder("Write a note", day.label).color(day.ink)
        .w(280.0).single_line()
        .on_edit(|s: &mut App| match s.reader.as_mut().and_then(|r| r.note.as_mut()) {
            Some(draft) => &mut draft.edit,
            None => &mut s.search,
        })
        .on_submit(|s: &mut App, _| keep(s, |r, lib, _| r.save_note(lib)));
    let save = ui::primary("note-save", "Save").on_press(|s: &mut App| keep(s, |r, lib, _| r.save_note(lib)));
    let panel = row().key("note-field").padding(6.0).pl(12.0).gap(8.0).center_y().radius(8.0).fill(day.wall).child(input).child(save)
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            if at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h {
                keep(s, |r, lib, _| r.save_note(lib));
            } else {
                tx.live_only();
            }
        });
    theme::floating().into_iter().fold(panel, El::box_shadow).box_shadow(theme::ring(1.0, rune::oklcha(0.0, 0.0, 0.0, 0.07)))
}

fn block(r: &Reader, p: &Palette, chapter: usize, index: usize, laid: &Laid, key: String) -> El {
    let (ty, flow_rev) = {
        let f = r.flow.borrow();
        (f.ty, f.rev)
    };
    let width = ty.column;
    match &laid.shape {
        Shape::Gap => el().w(width).h(laid.height),
        Shape::Picture { name, width: w, height: h } => {
            let opened = name.clone();
            let picture = match r.picture(name, *w) {
                Some(pixels) => el().role("button").label("Open the picture").size(*w, *h).pixels_fit(&pixels, SurfaceFit::Fill).clip_rounded(theme::RADIUS_COVER)
                    .opacity(if p.dark { 0.88 } else { 1.0 })
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut App| {
                        if let Some(r) = &mut s.reader {
                            r.pause();
                            r.zoomed = Some(opened.clone());
                        }
                    }),
                None => no_picture(*w, *h, p),
            };
            row().key(key).w(width).h(laid.height).pt(ty.line).justify_center().items_start().child(picture)
        }
        Shape::Missing { words } => el().key(key).w(width).h(laid.height).pt(ty.line).child(text(words).font(ty.caption()).color(p.label).w_full().wrap().align(Align::Center)),
        Shape::Opening { label, title, italic, struck, hang } => {
            let blocks = &r.book.chapters[chapter].blocks;
            // The first two headings of a chapter can be one opening: a label and a title.
            let (column, next) = r.around(chapter, index + 1);
            let titled = index + usize::from(column.blocks.get(next).is_some_and(|next| next.shape == Shape::Gap) && matches!(blocks[index + 1].kind, Kind::Heading(_)));
            let sought = r.sought.as_ref().filter(|sought| sought.place.chapter == chapter && (index..=titled).contains(&sought.place.block)).map(|sought| (sought.place.block, &sought.words));
            memo(key.clone(), (r.row.id, flow_rev, *p, sought), || {
                let found = |block: usize, from: usize, len: usize| {
                    let words = sought.filter(|(at, _)| *at == block).into_iter().flat_map(|(_, words)| words);
                    let inside = words.map(move |word| word.start.max(from) - from..word.end.min(from + len).saturating_sub(from));
                    inside.filter(|word| word.start < word.end).map(|word| band(word, p)).collect::<Vec<_>>()
                };
                let linked = |mut words: El, block: usize, from: usize, len: usize| {
                    for link in &blocks[block].links {
                        let range = link.range.start.max(from) - from..link.range.end.min(from + len).saturating_sub(from);
                        if let Some(target) = link_target(link).filter(|_| range.start < range.end) {
                            words = words.link(Link::new(range, target).hover(LinkPaint::new().underline(p.ink))).on_link(follow);
                        }
                    }
                    words
                };
                let placed = |words: El| match laid.align {
                    Side::Center => words.align(Align::Center),
                    Side::End => words.align(Align::End),
                    Side::Start => words,
                };
                let mut head = col().key(key.clone()).w(width).h(laid.height);
                if !label.is_empty() {
                    let words = running_head(label, p).w_full().wrap().text_highlights(found(index, 0, label.len()));
                    head = head.child(placed(linked(words, index, 0, label.len())).mb(LABEL_GAP));
                }
                let italic = italic.iter().map(|range| Span::new(range.start, range.end).italic()).collect();
                let from = blocks[titled].text.len().saturating_sub(title.len());
                let struck = struck.iter().map(|range| (range.start, range.end, None));
                let mut words = rich(title.clone(), italic).strikes(struck).font(ty.title()).color(p.ink).w_full().wrap().text_highlights(found(titled, from, title.len()));
                if *hang > 0.0 {
                    words = words.pl(*hang).text_indent(-*hang);
                }
                head.child(placed(linked(words, titled, from, title.len())))
            })
        }
        Shape::Heading | Shape::Text { .. } => {
            let chapter_marks = r.chapter_highlights(chapter);
            let marks_end = if chapter_marks.is_empty() { 0 } else { chapter_marks.partition_point(|h| h.start.block <= index) };
            let mut hasher = FastHasher::default();
            let mut mark_count = 0usize;
            for h in &chapter_marks[..marks_end] {
                if index <= h.end.block {
                    (h.id, h.start, h.end, h.tint as u8, h.stroke as u8).hash(&mut hasher);
                    mark_count += 1;
                }
            }
            let marks_sig = if mark_count == 0 { 0 } else { hasher.finish() };
            let sought = r.sought.as_ref().filter(|sought| (sought.place.chapter, sought.place.block) == (chapter, index)).map(|sought| &sought.words);
            memo(key.clone(), (r.row.id, flow_rev, *p, marks_sig, mark_count, sought), || {
                let heading = laid.shape == Shape::Heading;
                let quote = laid.shape == Shape::Text { quote: true };
                let src_block = &r.book.chapters[chapter].blocks[index];
                let composed = laid.composed(src_block);
                let spans = composed.spans.iter().map(|(range, face)| {
                    let span = Span::new(range.start, range.end);
                    match face {
                        Face::Italic => span.italic(),
                        Face::Bold => span.bold(),
                        Face::BoldItalic => span.bold().italic(),
                        Face::Caps => span.size(if laid.small { ty.small() } else { ty }.caps()),
                        Face::Regular => span,
                    }
                });
                let rules = composed.links.iter().filter(|_| !heading).map(|(range, _)| Span::new(range.start, range.end).underline(p.leader));
                let source = &src_block.text;
                let marked: Vec<(std::ops::Range<usize>, &Highlight)> = if mark_count == 0 {
                    Vec::new()
                } else {
                    chapter_marks[..marks_end].iter().filter(|h| index <= h.end.block).flat_map(|h| {
                        let from = if h.start.block == index { h.start.offset } else { 0 };
                        let to = if h.end.block == index { h.end.offset } else { source.len() };
                        composed.parts(composed.display_at(from)..composed.display_at(to)).into_iter().map(move |range| (range, h))
                    }).collect()
                };
                let with = |stroke: Stroke| marked.iter().filter(move |(_, h)| h.stroke == stroke);
                let underlines = with(Stroke::Underline).map(|(range, h)| Span::new(range.start, range.end).underline(theme::tint(h.tint).1));
                let inset = if quote { ty.indent() } else { 0.0 };
                let font = if heading { ty.heading() } else if laid.small { ty.caption() } else { ty.body() };
                let hung = if laid.marker.is_empty() { laid.hang } else { 0.0 };
                let mut words = rich(composed.display.clone(), spans.chain(rules).chain(underlines).collect()).font(font).color(p.ink)
                    .w(width - 2.0 * inset - laid.left - laid.hang + hung).pl(hung).wrap_greedy().selectable(true).selection_color(p.selection());
                words = match laid.align {
                    Side::Center => words.align(Align::Center),
                    Side::End => words.align(Align::End),
                    Side::Start if ty.justify && !heading => words.justify(),
                    Side::Start => words,
                };
                for (range, target) in &composed.links {
                    words = words.link(Link::new(range.clone(), target.clone()).hover(LinkPaint::new().underline(p.ink)));
                }
                // A press opens the first of these that is under it: a link of the book, then the smallest highlight.
                let mut by_size: Vec<_> = marked.iter().collect();
                by_size.sort_by_key(|(range, mark)| (range.len(), Reverse(mark.start), mark.end, Reverse(mark.id)));
                for (range, mark) in by_size {
                    words = words.link(Link::new(range.clone(), format!("mark:{}", mark.id)));
                }
                if !composed.links.is_empty() || !marked.is_empty() {
                    words = words.on_link(follow);
                }
                if laid.indent != 0.0 {
                    words = words.text_indent(laid.indent);
                }
                for hyphen in &composed.hyphens {
                    words = words.uncopied(hyphen.clone());
                }
                let found = sought.into_iter().flatten().flat_map(|range| composed.parts(composed.display_at(range.start)..composed.display_at(range.end))).map(|range| band(range, p));
                let bands = with(Stroke::Marker).map(|(range, h)| TextHighlight::new(range.clone(), theme::tint(h.tint).0).radius(3.0).pad(2.0).vpad(0.0).color(Palette::day().ink)).chain(found);
                let struck = src_block.struck.iter().flat_map(|range| composed.parts(composed.display_at(range.start)..composed.display_at(range.end))).map(|range| (range.start, range.end, None));
                let words = words.text_highlights(bands).strikes(struck.chain(with(Stroke::Strike).map(|(range, h)| (range.start, range.end, Some(theme::tint(h.tint).1)))));
                if heading {
                    el().key(key.clone()).w(width).pt(ty.line).child(words.key("words"))
                } else if !laid.marker.is_empty() {
                    let mut marker = text(&laid.marker).font(font).color(p.ink).w(laid.hang);
                    if let Some(target) = laid.marker_link.clone() {
                        marker = marker.role("link").cursor(Cursor::Pointer).on_press_tx(move |s: &mut App, tx: &mut Tx| follow(s, &target, tx));
                    }
                    row().key(key.clone()).w(width).px(inset).pl(inset + laid.left).items_start().child(marker).child(words.key("words"))
                } else if quote || laid.left > 0.0 {
                    el().key(key.clone()).w(width).px(inset).pl(inset + laid.left).child(words.key("words"))
                } else {
                    words.key(key.clone())
                }
            })
        }
    }
}

/// The band on words that a search found.
fn band(words: std::ops::Range<usize>, p: &Palette) -> TextHighlight {
    TextHighlight::new(words, p.band).radius(3.0).pad(2.0).vpad(0.0).color(p.ink)
}

fn follow(s: &mut App, target: &str, tx: &mut Tx) {
    if let Some(mark) = target.strip_prefix("mark:") {
        if let Some(r) = &mut s.reader {
            (r.marked, r.picked) = (mark.parse().ok(), None);
        }
        keep(s, |r, lib, _| r.save_note(lib));
        return;
    }
    if let Some(address) = target.strip_prefix("web:") {
        if let Err(e) = tx.open_url(address) {
            s.notice = Some(e.to_string());
        }
        return;
    }
    let place = target.strip_prefix("to:").and_then(|to| to.split_once(':')).and_then(|(chapter, block)| Some(Place { chapter: chapter.parse().ok()?, block: block.parse().ok()?, offset: 0 }));
    if let Some(place) = place {
        go_to(place)(s, tx);
        tx.request_poll();
    }
}

fn scrolled(r: &Reader, p: &Palette) -> El {
    let (offset, end) = (r.scroll.clone(), r.scroll_end.clone());
    let total = r.rows();
    // Each run of the view places the notes again.
    let notes = RefCell::new(FastMap::default());
    let rows = selectable(col().key("rows").w_full().growth(GrowthSpec::default()), r)
        .virtual_rows_version(r.row.id)
        .virtual_rows(total + 1, r.look.line() * 4.0, move |s: &App, i| {
            let Some(r) = &s.reader else { return Cow::Owned(block_key("", 0, i)) };
            if i == r.rows() {
                return Cow::Borrowed("end");
            }
            let (chapter, block) = r.block_of(i);
            Cow::Owned(block_key("", chapter, block))
        }, move |s: &App, i| scroll_row(s, i, &notes))
        .on_visible_rows(|s: &mut App, visible| {
            let now = s.time();
            let (Some(lib), Some(r)) = (&s.lib, &mut s.reader) else { return false };
            let shown = |r: &Reader| (r.standing_key(), r.toc_at(r.place), r.bookmark_here());
            let before = shown(r);
            // The row after the last block comes into view with the end of that block.
            let ended = visible.end > r.rows();
            let mut kept = Ok(());
            if ended != r.ended {
                r.ended = ended;
                kept = r.save(lib, now);
            }
            // Before a jump, the screen still shows the rows of a different place.
            if r.jump.is_none() && !visible.contains(&r.row_of(r.place.chapter, r.place.block)) {
                let (chapter, block) = r.block_of(visible.start.min(r.rows().saturating_sub(1)));
                r.place = Place { chapter, block, offset: 0 };
                kept = kept.and(r.keep_moving(lib, now));
            }
            let floats = r.picked.is_some() || r.marked.is_some() || r.note.is_some();
            let changed = before != shown(r) || floats && r.bottom != visible.end;
            r.bottom = visible.end;
            if let Err(e) = kept {
                s.notice = Some(not_kept(&e));
                return true;
            }
            changed
        });
    let sheet = col().key("page").grow(1.0).min_w(0.0).min_h(0.0).pt(SCROLL_TOP).child(rows).scroll(ScrollSpec::default())
        .on_scroll_offset(move |at: ScrollPos| {
            offset.set(at.offset[1]);
            end.set(at.max[1]);
        })
        .on_wheel(|s: &mut App, _, tx: &mut Tx| {
            match s.reader.as_mut().filter(|r| r.auto) {
                Some(r) => r.pause(),
                None => tx.live_only(),
            }
            false
        });
    let body = row().grow(1.0).min_h(0.0).children(r.panel.map(|_| side_panel(r, p))).child(sheet).children(r.bible.open.then(|| bible::view::pane(r, p)));
    let (through, left) = r.standing();
    let side = if r.panel.is_some() { SIDE } else { 0.0 };
    let head = row().key("standing").h(BAR_HEIGHT).pl(side + r.still_margin()).pr(r.still_margin()).justify_between().center_y().opacity(if r.zen.get() { 0.0 } else { 1.0 })
        .child(running_head(through, p))
        .child(running_head(left, p));
    let head = if r.bible.open { head.border_sides([0.0, 0.0, 1.0, 0.0], p.hairline) } else { head };
    col().w_full().h_full().child(head).child(body)
}

fn scroll_row(s: &App, i: usize, notes: &RefCell<FastMap<usize, Vec<Beside>>>) -> El {
    let Some(r) = &s.reader else { return el() };
    let p = r.look.palette();
    let line = r.look.line();
    if i == r.rows() {
        return col().key("end").w_full().h((r.window.get().1 * 0.45).max(240.0)).pt(2.0 * line).gap(24.0).items_center()
            .child(el().w(40.0).h(1.0).fill(p.leader))
            .children(next_in_series(s, r, &p));
    }
    let (chapter, index) = r.block_of(i);
    let (column, at) = r.around(chapter, index);
    let Some(laid) = column.blocks.get(at) else { return el() };
    let width = r.flow.borrow().ty.column;
    let mut cell = el().w(width).min_h(laid.height).child(block(r, &p, chapter, index, laid, block_key("text-", chapter, index)));
    if chapter == r.place.chapter && index == r.shown_in(r.place) {
        cell = cell.child(el().key("here").absolute(0.0, laid.line_top(r.place.offset, line)));
    }
    let room = (r.window.get().0 - if r.panel.is_some() { SIDE } else { 0.0 } - r.bible_width() - width) / 2.0;
    if room >= 43.0 + 192.0 + 12.0 {
        let mut notes = notes.borrow_mut();
        for beside in notes.entry(chapter).or_insert_with(|| notes_beside(r, chapter)).iter().filter(|beside| beside.block == index) {
            let Some(mark) = r.highlights.iter().find(|h| h.id == beside.mark) else { continue };
            let note = col().key(format!("note-{}", mark.id)).absolute(width + 43.0, beside.top).w(NOTE_WIDTH + 12.0).pl(12.0).gap(6.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], theme::tint(mark.tint).1)
                .child(text(&mark.note).font(note_style()).color(p.ink).w(NOTE_WIDTH).wrap())
                .child(text(crate::views::day(mark.created)).font(face(12.0, 400.0, 16.0)).color(p.label));
            cell = cell.child(note);
        }
    }
    cell = cell.children(floating(r, |start, end| {
        let (first, last) = (r.row_of(start.chapter, start.block), r.row_of(end.chapter, end.block));
        // The words can go on below the window. Then the last row that shows has the menu.
        let seen = r.bottom.saturating_sub(1);
        let held = (first..=last).contains(&seen);
        (i == if held { seen } else { last }).then(|| (if i == last { laid.line_top(end.offset, line) + line } else { laid.height }, held))
    }));
    row().w_full().pt(r.lead(chapter, index)).justify_center().child(cell)
}

const NOTE_WIDTH: f32 = 180.0;

fn note_style() -> TextStyle {
    face(13.0, 400.0, 19.0)
}

/// A note in the margin, with its top in the block beside it.
struct Beside {
    block: usize,
    top: f32,
    mark: i64,
}

/// The notes in the margin of a chapter. A note goes below the note before it, so it can be beside a later block than
/// its words, or beside a later chapter.
fn notes_beside(r: &Reader, chapter: usize) -> Vec<Beside> {
    // A note is not longer than this, so the chapters above it have no effect here.
    const REACH: f32 = 3000.0;
    let noted = |mark: &&Highlight| !mark.note.is_empty();
    if !r.highlights.iter().any(|mark| noted(&mark)) {
        return Vec::new();
    }
    let (mut first, mut above) = (chapter, 0.0);
    while first > 0 && above < REACH {
        first -= 1;
        above += r.column(first).height();
    }
    let line = r.look.line();
    let (mut start, mut free) = (0.0, f32::MIN);
    let mut tops = Vec::new();
    for at in first..=chapter {
        let column = r.column(at);
        for mark in r.chapter_highlights(at).iter().filter(noted) {
            let Some(top) = column.line_at(mark.start, line) else { continue };
            let top = free.max(start + top + 5.0);
            free = top + rune::text::measure(&mark.note, &[], note_style(), Some(NOTE_WIDTH)).1 + 34.0;
            tops.push((top, mark.id));
        }
        if at < chapter {
            start += column.height() + r.lead(at + 1, 0);
        }
    }
    let column = r.column(chapter);
    let end = if chapter + 1 < r.book.chapters.len() { start + column.height() + r.lead(chapter + 1, 0) } else { f32::MAX };
    tops.into_iter().filter(|(top, _)| (start..end).contains(top)).map(|(top, mark)| {
        let block = column.tops.partition_point(|y| start + y <= top).saturating_sub(1);
        Beside { block, top: top - start - column.tops[block], mark }
    }).collect()
}

fn next_in_series(s: &App, r: &Reader, p: &Palette) -> Option<El> {
    let read = &r.row;
    if read.series.is_empty() || read.series_index <= 0.0 {
        return None;
    }
    let next = s.data.books.iter().filter(|b| b.series == read.series && b.series_index > read.series_index).min_by(|a, b| a.series_index.total_cmp(&b.series_index))?;
    let id = next.id;
    let about = col().max_w(280.0).gap(2.0).pt(2.0)
        .child(text(format!("Next in {}", next.series)).font(italic(12.0, 16.0)).color(p.label).truncate())
        .child(text(&next.title).font(face(15.0, 500.0, 20.0)).color(p.ink).w_full().wrap().max_lines(2))
        .child(text(&next.author).font(face(13.0, 400.0, 18.0)).color(p.label).truncate());
    Some(ui::pressable(row().key("next-in-series").role("button").label(format!("Open {}, the next book in {}", next.title, next.series)).padding(10.0).gap(16.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
        .child(crate::views::cover(s, next, 56.0, 84.0, false))
        .child(about))
        .focus_ring(2.0, 2.0, p.ink)
        .on_press_tx(move |s: &mut App, tx: &mut Tx| {
            close(s, tx);
            // The book stays open when its note could not be saved.
            if s.reader.is_none() {
                crate::actions::open(s, id);
            }
        }))
}

fn side_panel(r: &Reader, p: &Palette) -> El {
    let choice = |key: &'static str, name: &'static str, panel: Panel| {
        tab(key, name, r.panel == Some(panel), p).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            if let Some(r) = s.reader.as_mut().filter(|r| r.panel != Some(panel)) {
                r.panel = Some(panel);
                tx.scroll_key_to(row_key(r, panel, r.tops[panel as usize]), 0.0);
            }
        })
    };
    let list = match r.panel {
        Some(Panel::Bookmarks) => bookmarks(r, p),
        Some(Panel::Highlights) => marked(r, p),
        Some(Panel::Search) => found(r),
        _ => contents(r, p),
    };
    let mut side = col().key("side").w(SIDE).h_full().px(12.0).pt(16.0).gap(12.0).border_sides([0.0, 1.0, 0.0, 0.0], p.hairline);
    if r.panel != Some(Panel::Search) {
        side = side.child(row().key("tabs").role("tablist").padding(2.0).radius(RADIUS_CONTROL).fill(p.track)
            .child(choice("tab-contents", "Contents", Panel::Contents))
            .child(choice("tab-bookmarks", "Bookmarks", Panel::Bookmarks))
            .child(choice("tab-highlights", "Highlights", Panel::Highlights)));
    }
    let side = side.child(col().key(format!("side-{:?}", r.panel)).w_full().grow(1.0).min_h(0.0).child(list).scroll(ScrollSpec::default()));
    if r.look.pages() { el().h_full().pt(BAR_HEIGHT).child(side) } else { side }
}

fn row_key(r: &Reader, panel: Panel, i: usize) -> String {
    match panel {
        Panel::Contents => format!("toc-{i}"),
        Panel::Bookmarks => format!("bookmark-{}", r.bookmarks.get(i).map_or(i as i64, |mark| mark.id)),
        Panel::Highlights => format!("mark-{}", r.highlights.get(i).map_or(i as i64, |mark| mark.id)),
        Panel::Search => "found-head".into(),
    }
}

/// Remembers the first row that shows, for the next time that the user opens the list.
fn keeps_top(list: El, panel: Panel) -> El {
    list.on_visible_rows(move |s: &mut App, visible| {
        if let Some(r) = &mut s.reader {
            r.tops[panel as usize] = visible.start;
        }
        false
    })
}

pub(crate) fn tab(key: &'static str, name: &'static str, on: bool, p: &Palette) -> El {
    let cell = ui::focusable(row().key(key).role("tab").checked(on)).w_frac(1.0 / 3.0).h(28.0).center().radius(4.0).child(ui::label(name, p).color(if on { p.ink } else { p.label }));
    if on { cell.fill(p.segment) } else { cell }
}

fn go_to(place: Place) -> impl Fn(&mut App, &mut Tx) {
    move |s: &mut App, tx: &mut Tx| {
        go(s, tx, |r| r.leap(place));
        if let Some(r) = s.reader.as_mut().filter(|r| r.back.is_some()) {
            glimpse_bar(r, tx);
        }
    }
}

/// A scroll has no ribbon on the page, so the toolbar shows the change.
pub fn bookmark(s: &mut App, tx: &mut Tx) {
    keep(s, |r, lib, now| r.toggle_bookmark(lib, now));
    if let Some(r) = s.reader.as_mut().filter(|r| !r.look.pages()) {
        glimpse_bar(r, tx);
    }
}

fn glimpse_bar(r: &mut Reader, tx: &mut Tx) {
    if !r.zen.get() {
        r.show_bar();
        r.leave_bar(tx.clock(), tx);
    }
}

pub fn go_back(s: &mut App, tx: &mut Tx) {
    if let Some(back) = s.reader.as_mut().and_then(|r| r.back.take()) {
        go(s, tx, |r| r.go(back.from));
        tx.request_poll();
    }
}

fn go(s: &mut App, tx: &mut Tx, to: impl FnOnce(&mut Reader)) {
    if s.reader.as_ref().is_some_and(|r| r.look.pages()) {
        tx.instant();
    }
    keep(s, |r, lib, now| {
        let left = r.save(lib, now);
        to(r);
        left.and(r.save(lib, now))
    });
}

struct Entry<'a> {
    number: Option<String>,
    name: &'a str,
    page: Option<usize>,
    here: bool,
    part: bool,
    depth: usize,
}

fn contents_row(key: String, entry: Entry, p: &Palette) -> El {
    let figures = tabular(face(12.0, 400.0, 16.0));
    let page = text(entry.page.map(|n| n.to_string()).unwrap_or_default()).font(figures).color(p.label);
    let line = row().role("link").min_h(32.0).px(8.0).py(8.0).gap(8.0).items_start().radius(RADIUS_CONTROL);
    let line = if entry.here { line.fill(p.plinth).current(Current::True) } else { line.hover_fill(p.hover()) };
    let name = entry.name.replace('\n', " ");
    if entry.part {
        let label = text(name).font(small_caps(tracked(face(13.0, 500.0, 16.0), 0.06))).color(p.label).shrink().wrap().max_lines(3);
        return el().key(key).w_full().pt(8.0).child(line.key("part").w_full().child(label).child(el().grow(1.0)).child(page));
    }
    let step = if entry.number.is_some() { 0.0 } else { 14.0 * entry.depth.min(3) as f32 };
    line.key(key).pl(8.0 + step)
        .children(entry.number.map(|number| text(number).font(figures).color(p.label).w(18.0)))
        .child(text(name).font(face(13.0, if entry.here { 500.0 } else { 400.0 }, 16.0)).color(p.ink).shrink().wrap().max_lines(3))
        .child(ui::leader(p).mt(4.0))
        .child(page)
}

fn contents(r: &Reader, p: &Palette) -> El {
    if r.book.toc.is_empty() {
        return col().w_full().child(empty_list("This book has no contents list.", p));
    }
    let list = col()
        .key("contents")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(r.row.id)
        .virtual_rows(
            r.book.toc.len(),
            32.0,
            |_: &App, i| Cow::Owned(format!("toc-{i}")),
            |s: &App, i| {
                let Some(r) = &s.reader else { return el() };
                let Some(entry) = r.book.toc.get(i) else { return el() };
                let p = r.look.palette();
                let here = r.toc_at(r.place) == Some(i);
                let place = Place { chapter: entry.chapter, block: entry.block, offset: 0 };
                let page = r.laid_page(place);
                memo(format!("toc-{i}"), (r.row.id, page, here, p), || {
                    let (number, parsed_name) = &r.toc_parsed[i];
                    let number = r.toc_has_numbers.then(|| number.filter(|_| !parsed_name.is_empty()).map(|n| n.to_string()).unwrap_or_default());
                    let part = r.book.toc.get(i + 1).is_some_and(|next| next.depth > entry.depth);
                    // The row of a part has no column for the number.
                    let name = if part || parsed_name.is_empty() { entry.title.as_str() } else { parsed_name.as_str() };
                    contents_row(format!("toc-{i}"), Entry { number, name, page, here, part, depth: entry.depth }, &p).on_press_tx(go_to(place))
                })
            },
        );
    keeps_top(list, Panel::Contents)
}

fn empty_list(words: &str, p: &Palette) -> El {
    text(words).font(face(13.0, 400.0, 19.0)).color(p.label).w_full().wrap().px(8.0).py(8.0)
}

fn bookmarks(r: &Reader, p: &Palette) -> El {
    if r.bookmarks.is_empty() {
        return col().w_full().child(empty_list("No bookmarks yet. Bookmark in the toolbar marks the page you are on.", p));
    }
    let list = col().key("bookmarks").w_full().growth(GrowthSpec::default()).virtual_overscan(0.5, 0.25).virtual_rows(
        r.bookmarks.len(),
        50.0,
        |s: &App, i| Cow::Owned(s.reader.as_ref().map_or_else(String::new, |r| row_key(r, Panel::Bookmarks, i))),
        |s: &App, i| {
            let Some(r) = &s.reader else { return el() };
            let Some(mark) = r.bookmarks.get(i) else { return el() };
            let p = r.look.palette();
            let id = mark.id;
            let page = format!("Page {}", r.laid_page(mark.place).unwrap_or(mark.page as usize));
            let (name, at) = if mark.label.is_empty() { (page, String::new()) } else { (mark.label.clone(), format!("{page} · ")) };
            col().key(format!("bookmark-{id}")).role("link").px(8.0).py(8.0).gap(2.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
                .child(ui::name(name, &p).w_full().wrap().max_lines(2))
                .child(text(format!("{at}{}", crate::views::day(mark.created))).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
                .on_press_tx(go_to(mark.place))
                .on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
                    tx.popup_menu(PopupMenu::new().item(PopupItem::new("remove", "Remove bookmark")), press, move |s: &mut App, picked, _| {
                        if picked.is_some() {
                            keep(s, |r, lib, _| r.remove_bookmark(lib, id));
                        }
                    });
                })
        },
    );
    keeps_top(list, Panel::Bookmarks)
}

fn marked(r: &Reader, p: &Palette) -> El {
    if r.highlights.is_empty() {
        return col().w_full().child(empty_list("No highlights yet. Select some text to make one.", p));
    }
    let list = col()
        .key("marked")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows(
            r.highlights.len(),
            84.0,
            |s: &App, i| Cow::Owned(s.reader.as_ref().map_or_else(String::new, |r| row_key(r, Panel::Highlights, i))),
            |s: &App, i| {
                let Some(r) = &s.reader else { return el() };
                let Some(mark) = r.highlights.get(i) else { return el() };
                let p = r.look.palette();
                let id = mark.id;
                let mut cell = col().key(format!("mark-{id}")).px(8.0).py(8.0).gap(4.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
                    .child(text(&mark.text).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap().max_lines(3));
                if !mark.note.is_empty() {
                    cell = cell.child(text(&mark.note).font(face(12.0, 400.0, 17.0).italic()).color(p.label).w_full().wrap().max_lines(2));
                }
                let pen = (mark.tint, mark.stroke);
                let page = r.laid_page(mark.start).unwrap_or(mark.page as usize);
                let place = row().gap(6.0).center_y()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(theme::tint(mark.tint).1))
                    .child(text(format!("{} · page {page}", mark.label)).font(tabular(face(12.0, 400.0, 16.0))).color(p.label).grow(1.0).min_w(0.0).truncate());
                cell.child(place)
                    .on_press_tx(go_to(mark.start))
                    .on_secondary_press(move |s: &mut App, press, tx: &mut Tx| {
                        keep(s, |r, lib, _| r.save_note(lib));
                        let colours = Tint::ALL.into_iter().fold(PopupMenu::new(), |menu, t| menu.item(PopupItem::new(format!("tint:{}", t as u8), t.name()).checked(t == pen.0)));
                        let strokes = Stroke::ALL.into_iter().fold(PopupMenu::new(), |menu, st| menu.item(PopupItem::new(format!("stroke:{}", st as u8), st.name()).checked(st == pen.1)));
                        let menu = PopupMenu::new().item(PopupItem::new("note", "Edit note…")).submenu("Colour", colours).submenu("Style", strokes).separator().item(PopupItem::new("remove", "Remove highlight"));
                        tx.popup_menu(menu, press, move |s: &mut App, picked, tx: &mut Tx| keep(s, |r, lib, _| match picked.as_deref().map(|picked| picked.split_once(':').unwrap_or((picked, ""))) {
                            Some(("remove", _)) => r.remove_highlights(lib, &[id]),
                            Some(("tint", n)) => r.repen(lib, id, (n.parse().ok().and_then(|n: usize| Tint::ALL.get(n).copied()).unwrap_or(pen.0), pen.1)),
                            Some(("stroke", n)) => r.repen(lib, id, (pen.0, n.parse().ok().and_then(|n: usize| Stroke::ALL.get(n).copied()).unwrap_or(pen.1))),
                            Some(_) if r.note.is_none() => {
                                if let Some(mark) = r.highlights.iter().find(|h| h.id == id) {
                                    r.note = Some(NoteDraft { highlight: id, edit: TextEdit::new(mark.note.clone()) });
                                    let start = mark.start;
                                    r.go(start);
                                    tx.focus_when_shown("note", false);
                                }
                                Ok(())
                            }
                            _ => Ok(()),
                        }));
                    })
            },
        );
    keeps_top(list, Panel::Highlights)
}

fn found(r: &Reader) -> El {
    col()
        .key("found")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows(
            1 + r.found.len(),
            76.0,
            |_: &App, i| if i == 0 { Cow::Borrowed("found-head") } else { Cow::Owned(format!("found-{}", i - 1)) },
            |s: &App, i| {
                let Some(r) = &s.reader else { return el() };
                let p = r.look.palette();
                if i == 0 {
                    let input = rune::text_input(&r.find, face(13.0, 400.0, 16.0)).key("find").label("Search in this book").placeholder("Search in this book", p.label).color(p.ink)
                        .grow(1.0).min_w(0.0).single_line()
                        .on_edit(|s: &mut App| match &mut s.reader {
                            Some(r) => &mut r.find,
                            None => &mut s.search,
                        })
                        .on_input_key(|s: &mut App, event, _| {
                            let escape = event.key == Key::Escape;
                            if let Some(r) = s.reader.as_mut().filter(|_| escape) {
                                r.show_panel(None);
                            }
                            escape
                        })
                        .on_submit(|s: &mut App, _| crate::text_search::find_in_book(s));
                    let field = row().h(32.0).mx(8.0).pl(34.0).pr(10.0).center_y().radius(RADIUS_CONTROL).box_shadow(theme::inner_edge(p.field_edge())).child(input).child(ui::search_icon(p.label).absolute(10.0, 8.0));
                    let words = r.find.text.trim();
                    let count = match r.found.len() {
                        _ if words.is_empty() || words != r.asked => "Press Return to search.".to_string(),
                        0 => "Nothing found.".to_string(),
                        n if n < r.places => format!("First {n} of {} places", r.places),
                        n => crate::views::plural(n, "place", "places"),
                    };
                    let everywhere = (!words.is_empty() && s.text.is_some()).then(|| {
                        let words = words.to_string();
                        ui::word("find-everywhere", "Search all books", false, &p).on_press_tx(move |s: &mut App, tx: &mut Tx| crate::text_search::ask_from_reader(s, words.clone(), tx))
                    });
                    let state = row().w_full().h(28.0).pl(8.0).justify_between().center_y().child(text(count).font(tabular(face(12.0, 400.0, 16.0))).color(p.label)).children(everywhere);
                    return col().w_full().gap(4.0).pb(4.0).child(field).child(state);
                }
                let Some(hit) = r.found.get(i - 1) else { return el() };
                col().key(format!("found-{}", i - 1)).px(8.0).py(8.0).gap(4.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
                    .child(rich(&hit.snippet, Vec::new()).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap().max_lines(3).text_highlights(hit.marks.iter().map(|m| TextHighlight::new(m.clone(), p.band).radius(3.0).pad(2.0).vpad(0.0).color(p.ink))))
                    .child(text(&hit.label).font(face(12.0, 400.0, 16.0)).color(p.label).w_full().truncate())
                    .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                        let Some(r) = &mut s.reader else { return };
                        let Some(hit) = r.found.get(i - 1) else { return };
                        let opens = hit.opens;
                        r.sought = Some(Sought { place: hit.place, words: hit.words.clone() });
                        go_to(opens)(s, tx);
                    })
            },
        )
}

fn appearance(r: &Reader, p: &Palette) -> El {
    let look = r.look;
    let night = Palette { ink: theme::rgb(0xE8E8E8), ..Palette::night() };
    let papers = [(Paper::White, "White", Palette::day()), (Paper::Paper, "Paper", Palette::paper()), (Paper::Dusk, "Dusk", Palette::dusk()), (Paper::Night, "Night", night)];
    let swatches = row().gap(12.0).children(papers.into_iter().map(|(paper, name, tone)| {
        let on = look.paper == paper;
        let tile = row().w_full().h(44.0).center().radius(6.0).fill(tone.wall).child(text("Aa").font(face(17.0, 400.0, 20.0)).color(tone.ink));
        let tile = if on { tile.box_shadow(theme::ring(2.0, p.panel)).box_shadow(theme::ring(4.0, p.ink)) } else { tile.box_shadow(theme::inner_edge(p.field_edge())) };
        col().key(name).role("radio").checked(on).grow(1.0).gap(6.0).items_center()
            .child(tile)
            .child(text(name).font(face(12.0, 400.0, 16.0)).color(if on { p.ink } else { p.label }))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                tx.instant();
                restyle(s, |r| r.look.paper = paper);
            })
    }));
    let fonts = [(Font::Literata, "Literata"), (Font::Newsreader, "Newsreader"), (Font::Inter, "Inter"), (Font::Publisher, "Publisher’s")];
    let faces = row().gap(4.0).children(fonts.into_iter().map(|(font, name)| {
        let on = look.font == font;
        let offered = font != Font::Publisher || r.has_publisher_font();
        let tile = col().key(name).role("radio").checked(on).grow(1.0).h(56.0).gap(2.0).center().radius(6.0).hover_fill(p.plinth)
            .child(text("Ag").font(family(face(20.0, 400.0, 24.0), r.family(font))).color(p.ink))
            .child(text(name).font(face(12.0, 400.0, 16.0)).color(if on { p.ink } else { p.label }));
        let tile = if on { tile.fill(p.plinth) } else { tile };
        if offered {
            return tile.on_press(move |s: &mut App| restyle(s, |r| r.look.font = font));
        }
        // Rune shows no tooltip for an inert element.
        col().grow(1.0).help("This book has no typeface of its own").child(tile.opacity(0.4).inert())
    }));
    let share = (look.size - SIZES.0) / (SIZES.1 - SIZES.0);
    let track = ui::focusable(row().key("size").role("slider").label("Type size").range_value(f64::from(look.size), f64::from(SIZES.0), f64::from(SIZES.1)).grow(1.0).h(24.0).center_y())
        .child(el().w_frac((share * 0.98).min(0.935)).h(2.0).fill(p.ink))
        .child(el().size(14.0, 14.0).radius(7.0).fill(p.ink))
        .child(el().grow(1.0).h(2.0).fill(p.segment))
        .on_drag(|s: &mut App, drag: &mut Drag, _| {
            let size = (SIZES.0 + (drag.x / drag.w.max(1.0)).clamp(0.0, 1.0) * (SIZES.1 - SIZES.0)).round();
            if s.reader.as_ref().is_some_and(|r| r.look.size != size) {
                restyle(s, |r| r.look.size = size);
            }
        })
        .on_step(|s: &mut App, steps, _| restyle(s, |r| r.look.size = (r.look.size + steps as f32).clamp(SIZES.0, SIZES.1)));
    let size = row().h(24.0).gap(12.0).center_y()
        .child(text("A").font(face(13.0, 400.0, 16.0)).color(p.label))
        .child(track)
        .child(text("A").font(face(21.0, 400.0, 24.0)).color(p.label))
        .child(text(format!("{:.0} pt", look.size)).font(tabular(face(13.0, 400.0, 16.0))).color(p.ink).w(36.0).align(Align::End));
    let steps = [Step::Less, Step::Normal, Step::More];
    let step_at = |step: Step| steps.iter().position(|s| *s == step).unwrap_or(1);
    let layouts = [Layout::Pages, Layout::Scroll, Layout::AutoScroll];
    let switch = |key: &'static str, name: &'static str, on: bool| {
        ui::focusable(row().key(key).role("switch").label(name).checked(on)).w(34.0).h(20.0).padding(2.0).radius(10.0)
            .fill(if on { p.ink } else { p.leader })
            .child(el().size(16.0, 16.0).radius(8.0).fill(p.wall).ml(if on { 14.0 } else { 0.0 }))
    };
    let bible = row().pt(12.0).justify_between().center_y().border_sides([1.0, 0.0, 0.0, 0.0], p.hairline)
        .child(col().gap(2.0)
            .child(text("Bible").font(face(13.0, 400.0, 16.0)).color(p.ink))
            .child(text("Open a verse you select beside the book").font(face(12.0, 400.0, 16.0)).color(p.label)))
        .child(switch("bible", "Bible", r.bible.on).on_press(bible::view::switch));
    let setting = |name: &str, control: El| row().h(32.0).justify_between().center_y().child(text(name).font(face(13.0, 400.0, 16.0)).color(p.ink)).child(control);
    let settings = col().gap(8.0)
        .child(setting("Line spacing", choices("spacing", ["Tight", "Normal", "Loose"], step_at(look.spacing), p, move |r, i| r.look.spacing = steps[i])))
        .child(setting("Margins", choices("margins", ["Narrow", "Normal", "Wide"], step_at(look.margins), p, move |r, i| r.look.margins = steps[i])))
        .child(setting("Layout", choices("layout", ["Pages", "Scroll", "Auto-scroll"], layouts.iter().position(|l| *l == look.layout).unwrap_or(0), p, move |r, i| {
            r.look.layout = layouts[i];
            r.auto = layouts[i] == Layout::AutoScroll;
        })))
        .child(setting("Justify and hyphenate", switch("justify", "Justify and hyphenate", look.justify).on_press(|s: &mut App| restyle(s, |r| r.look.justify = !r.look.justify))))
        .child(bible);
    let panel = col().key("appearance").pin(None, Some(60.0), Some(12.0), None).w(356.0).padding(20.0).gap(20.0).radius(RADIUS_SHEET).continuous_corners().fill(p.panel)
        .child(swatches).child(faces).child(size).child(settings)
        .on_escape(|s: &mut App, _| {
            if let Some(r) = &mut s.reader {
                r.appearance = false;
            }
        })
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            let outside = at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h;
            match s.reader.as_mut().filter(|_| outside && at.window_y > BAR_HEIGHT) {
                Some(r) => r.appearance = false,
                None => tx.live_only(),
            }
        });
    float_panel(panel, p)
}

pub(crate) fn float_panel(panel: El, p: &Palette) -> El {
    let panel = if p.dark { panel.box_shadow(theme::panel_ring()) } else { theme::floating().into_iter().fold(panel.box_shadow(theme::ring(1.0, rune::oklcha(0.0, 0.0, 0.0, 0.07))), El::box_shadow) };
    panel.transition(rune::Transition::scale(0.97).combined(rune::Transition::opacity()))
        .transition_motion(rune::Curve::tween(0.15, rune::Easing::EASE_OUT), rune::Curve::tween(0.12, rune::Easing::EASE_OUT))
}

fn choices(key: &'static str, names: [&'static str; 3], chosen: usize, p: &Palette, pick: impl Fn(&mut Reader, usize) + Copy + 'static) -> El {
    row().key(key).role("radiogroup").padding(2.0).radius(6.0).fill(p.track).children(names.into_iter().enumerate().map(|(i, name)| {
        let on = i == chosen;
        let item = ui::focusable(row().key(name).role("radio").checked(on)).h(28.0).px(10.0).center_y().radius(4.0)
            .child(text(name).font(face(12.0, 500.0, 16.0)).color(if on { p.ink } else { p.label }))
            .on_press(move |s: &mut App| restyle(s, |r| pick(r, i)));
        if on { item.fill(p.segment) } else { item }
    }))
}

pub fn block_in(path: &str) -> Option<(usize, usize)> {
    path.rsplit('/').find_map(parse_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::{Block, Book, Chapter};
    use rune::{Env, Runtime};

    fn scroll(name: &str, chapters: Vec<Vec<Block>>) -> Runtime<App> {
        let home = std::env::temp_dir().join(format!("ribbon-scroll-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut app = App::blank(home);
        app.demo = true;
        app.create_library();
        let lib = app.lib.as_ref().unwrap();
        let book = Book { chapters: chapters.into_iter().map(|blocks| Chapter { title: String::new(), blocks }).collect(), ..Book::default() };
        lib.db.add_book("a.epub", "epub", &book.meta, (10, book.words()), None, 1).unwrap();
        let row = lib.db.books().unwrap().remove(0);
        app.reader = Some(Reader::new(lib, row, book, Place::default(), None));
        app.screen = Screen::Reader;
        let mut rt = Runtime::new(app, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<App>) {
        for _ in 0..3 {
            rt.update(|s, tx| {
                if let Some(r) = &mut s.reader {
                    r.tick(0.0, tx);
                }
            });
            rt.frame(0.0);
            rt.settle_all();
        }
    }

    fn top(rt: &Runtime<App>, key: &str) -> Option<f32> {
        rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect[1])
    }

    fn para(text: String) -> Block {
        Block { text, paragraph: true, ..Block::default() }
    }

    #[test]
    fn a_book_ends_when_the_end_of_its_last_block_shows() {
        let last = [para("The whale swam on. ".repeat(600)), para("The end.".into()), Block { kind: Kind::Image, text: "A map".into(), ..Block::default() }];
        for (i, last) in last.into_iter().enumerate() {
            let blocks = (0..30).map(|_| para("Call me Ishmael. ".repeat(20))).chain([last]).collect();
            let mut rt = scroll("end", vec![blocks]);
            let mut steps = 0;
            while !rt.state.reader.as_ref().unwrap().ended {
                assert!(top(&rt, "end").is_none_or(|end| end >= 899.0), "{i}: the end shows");
                assert!(steps < 1000, "{i}: the book has no end");
                steps += 1;
                rt.wheel(700.0, 500.0, -40.0);
                rt.frame(0.0);
            }
            assert!(top(&rt, "end").is_some_and(|end| end < 901.0), "{i}: the last block does not show in full");
            let _ = std::fs::remove_dir_all(&rt.state.home);
        }
    }

    #[test]
    fn a_word_in_the_title_below_a_label_opens_with_the_title_in_view() {
        let heading = |level: u8, text: &str| Block { kind: Kind::Heading(level), text: text.into(), ..Block::default() };
        let text = || (0..30).map(|_| para("Call me Ishmael. ".repeat(20)));
        let mut rt = scroll("title", vec![text().collect(), [heading(2, "Chapter 2"), heading(1, "The Carpet-Bag")].into_iter().chain(text()).collect()]);
        rt.update(|s, _| {
            let r = s.reader.as_mut().unwrap();
            r.find = TextEdit::new("carpet");
            r.search();
            let opens = r.found[0].opens;
            r.leap(opens);
        });
        settle(&mut rt);
        let top = top(&rt, "text-b1-0").unwrap();
        assert!((BAR_HEIGHT..450.0).contains(&top), "{top}");
        let _ = std::fs::remove_dir_all(&rt.state.home);
    }

    #[test]
    fn the_address_of_words_has_no_marks_of_an_address() {
        let ask = |words: &str| asked(words, "_");
        assert_eq!(ask("100% sure"), "100%25_sure");
        assert_eq!(ask("C#"), "C%23");
        assert_eq!(ask("Yes? No"), "Yes%3F_No");
        assert_eq!(ask("“Who is\nit?” "), "Who_is_it");
        assert_eq!(ask("\"café\","), "caf%C3%A9");
        assert_eq!(ask("?"), "%3F");
    }
}
