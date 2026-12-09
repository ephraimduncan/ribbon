//! The reader on screen: pages or a scroll of text, the toolbar, and the panels it opens.

use super::flow::{Column, LABEL_GAP, LABEL_LINE, Laid, Shape, labels_next};
use super::lines::Face;
use super::{BAR_HEIGHT, BODY_TOP, Bar, Font, HEAD, Layout, NoteDraft, Panel, Paper, Reader, SCROLL_TOP, SIDE, SIZES, Step, parse_key};
use crate::bible;
use crate::book::html::Align as Side;
use crate::hash::FastHasher;
use crate::library::Library;
use crate::library::db::{Highlight, Pen, Place, Stroke, Tint};
use crate::state::{App, Screen, Sheet};
use crate::theme::{self, Palette, RADIUS_CONTROL, RADIUS_SHEET, face, family, old_style, small_caps, tabular, tracked};
use crate::ui;
use rune::memo::memo;
use rune::shape::{Area, FillRule, Path};
use rune::{Align, Cursor, Cx, Drag, El, GrowthSpec, Link, LinkPaint, PopupItem, PopupMenu, ScrollPos, ScrollSpec, Shape as Drawing, Span, SurfaceFit, TextEdit, TextHighlight, Tx, canvas, col, el, rich, row, text};
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

pub fn block_key(prefix: &str, chapter: usize, block: usize) -> String {
    format!("{prefix}b{chapter}-{block}")
}

/// Runs a reader action that needs the library and the time.
pub(crate) fn act(s: &mut App, f: impl FnOnce(&mut Reader, &Library, i64)) {
    let now = s.time();
    if let (Some(lib), Some(reader)) = (&s.lib, &mut s.reader) {
        f(reader, lib, now);
    }
}

/// Changes how the page looks, lays the book out again and remembers the choice.
fn restyle(s: &mut App, f: impl FnOnce(&mut Reader)) {
    act(s, |r, lib, _| {
        f(r);
        r.retype();
        r.jump = Some(r.place);
        r.save_look(lib);
    });
}

pub fn close(s: &mut App, tx: &mut Tx) {
    act(s, |r, lib, now| r.save(lib, now));
    if s.reader.take().is_some_and(|r| r.zen) {
        tx.set_full_screen(false);
    }
    s.screen = Screen::Library;
    s.refresh();
}

/// Starts or stops the zen mode. It starts with the panels and the toolbar put away.
pub fn toggle_zen(s: &mut App, tx: &mut Tx) {
    let Some(r) = &mut s.reader else { return };
    r.zen = !r.zen;
    if r.zen {
        (r.panel, r.appearance, r.bar) = (None, false, Bar::Hidden);
        r.retype();
    }
    tx.set_full_screen(r.zen);
}

pub fn turn(s: &mut App, forward: bool, tx: &mut Tx) {
    // A page turn cuts straight to the next spread instead of stacking crossfading pages.
    tx.instant();
    act(s, |r, lib, now| {
        r.turn(forward);
        r.save(lib, now);
    });
}

pub fn view(s: &App, _: &mut Cx<App>) -> El {
    let Some(r) = &s.reader else { return el() };
    let p = r.look.palette();
    let page = if r.look.pages() { paged(r, &p) } else { scrolled(r, &p) };
    let mut window = el().key("reader").w_full().h_full().fill(p.wall).child(page)
        .on_layout(|s: &mut App, [_, _, w, h]| {
            if let Some(r) = &mut s.reader {
                r.window.set((w, h));
                r.retype();
            }
        })
        .on_pointer_move_local(|s: &mut App, at, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            let before = r.bar;
            if at.y <= BAR_HEIGHT {
                r.show_bar();
            } else {
                r.leave_bar(tx.clock(), tx);
            }
            if r.bar == before {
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

/// A picture as large as the window lets it be, up to twice its own size. A press anywhere
/// puts it back.
fn zoomed(r: &Reader, p: &Palette, name: &str) -> El {
    let (window_w, window_h) = r.window.get();
    let (w, h) = r.picture_size(name).unwrap_or((1.0, 1.0));
    let scale = ((window_w - 48.0).max(1.0) / w.max(1.0)).min((window_h - 48.0).max(1.0) / h.max(1.0)).min(2.0);
    let (w, h) = ((w * scale).round(), (h * scale).round());
    let picture = el().size(w, h).pixels_fit(&r.picture(name, w), SurfaceFit::Fill);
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

fn toolbar(r: &Reader, p: &Palette) -> El {
    let back = row().key("back").role("button").h(28.0).gap(4.0).center_y().child(ui::back_arrow(p.ink)).child(ui::label("Library", p)).on_press_tx(close);
    let toggle = |panel: Panel| move |s: &mut App| {
        if let Some(r) = &mut s.reader {
            r.panel = if r.panel == Some(panel) { None } else { Some(panel) };
            r.appearance = false;
            r.retype();
        }
    };
    let contents = matches!(r.panel, Some(Panel::Contents | Panel::Bookmarks | Panel::Highlights));
    let tools = row().grow(1.0).justify_end().center_y()
        .child(ui::word("tool-contents", "Contents", contents, p).on_press(move |s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.panel = if contents { None } else { Some(Panel::Contents) };
                r.appearance = false;
                r.retype();
            }
        }))
        .child(ui::word("tool-search", "Search", r.panel == Some(Panel::Search), p).on_press(toggle(Panel::Search)))
        .child(ui::word("tool-bookmark", "Bookmark", r.bookmark_here().is_some(), p).on_press(|s: &mut App| act(s, |r, lib, now| r.toggle_bookmark(lib, now))))
        .children(r.bible.on.then(|| ui::word("tool-bible", "Bible", r.bible.open, p).on_press_tx(bible::view::toggle)))
        .child(ui::word("tool-stats", "Statistics", false, p).on_press(|s: &mut App| {
            // The time up to this moment counts, so the page is saved before the sheet reads the figures.
            act(s, |r, lib, now| r.save(lib, now));
            s.refresh();
            s.sheet = s.reader.as_ref().map(|r| Sheet::Stats(r.row.id));
        }))
        .child(ui::word("tool-zen", "Zen", r.zen, p).on_press_tx(toggle_zen))
        .child(ui::word("tool-look", "Aa", r.appearance, p).on_press(|s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.appearance = !r.appearance;
            }
        }));
    let title = row().gap(8.0).center_y()
        .child(text(&r.row.title).font(face(13.0, 500.0, 16.0)).color(p.ink))
        .child(text(r.label_at(r.place)).font(face(13.0, 400.0, 16.0)).color(p.label));
    row().key("toolbar").absolute(0.0, 0.0).w_full().h(BAR_HEIGHT).pl(20.0).pr(12.0).center_y().fill(p.wall).border_sides([0.0, 0.0, 1.0, 0.0], p.hairline).window_drag()
        .child(row().grow(1.0).gap(20.0).center_y().child(el().w(52.0)).child(back))
        .child(title)
        .child(tools)
}

pub(crate) fn running_head(s: impl Into<String>, p: &Palette) -> El {
    text(s).font(small_caps(tracked(face(14.0, 400.0, 16.0), 0.06))).color(p.label)
}

fn paged(r: &Reader, p: &Palette) -> El {
    let spread = r.spread();
    let chapter = r.place.chapter;
    let column = r.column(chapter);
    let first = r.local_page(r.place);
    let (before, _) = r.page_counts(chapter);
    let two = spread.pages == 2;
    let name = r.toc_at(r.place).and_then(|i| r.toc_parsed.get(i)).map(|(_, name)| name.as_str()).unwrap_or_default();
    let mut heads = row().h(HEAD).px(spread.margin).gap(spread.gap).items_end().opacity(if r.bar_shown() || r.zen { 0.0 } else { 1.0 })
        .child(running_head(&r.row.title, p).w(spread.column).truncate());
    let mut numbers = row().grow(1.0).min_h(0.0).px(spread.margin).pt(28.0).gap(spread.gap).opacity(if r.zen { 0.0 } else { 1.0 })
        .child(text((before + first + 1).to_string()).font(old_style(face(13.0, 400.0, 16.0))).color(p.label).w(spread.column));
    let mut pages = row().h(spread.height + BODY_TOP).px(spread.margin).pt(BODY_TOP).gap(spread.gap).child(page(r, p, &column, chapter, first, "left-"));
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
        .on_wheel(|s: &mut App, wheel, tx: &mut Tx| swipe(s, wheel.dx, wheel.dy, wheel.phase, tx));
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

/// A swipe drags the page with the fingers. Let go past a quarter of the width and it turns;
/// short of that it comes back.
fn swipe(s: &mut App, dx: f32, dy: f32, phase: rune::GesturePhase, tx: &mut Tx) -> bool {
    let Some(r) = &mut s.reader else { return false };
    let width = r.window.get().0;
    match phase {
        rune::GesturePhase::Ended => {
            let pulled = std::mem::take(&mut r.swipe);
            if pulled.abs() > width * 0.25 {
                turn(s, pulled < 0.0, tx);
            }
            true
        }
        _ if dx.abs() > dy.abs() || r.swipe != 0.0 => {
            r.swipe += dx;
            true
        }
        _ => false,
    }
}

/// One page: the part of the chapter's column that it shows.
fn page(r: &Reader, p: &Palette, column: &Column, chapter: usize, number: usize, prefix: &'static str) -> El {
    let spread = r.spread();
    let top = number as f32 * spread.height;
    let bottom = top + spread.height;
    let mut frame = el().w(spread.column).h(spread.height).clip_soft(0.0);
    let first_block = column.tops.partition_point(|&y| y <= top).saturating_sub(1);
    for i in first_block..column.blocks.len() {
        let y = column.tops[i];
        if y >= bottom {
            break;
        }
        let laid = &column.blocks[i];
        if y + laid.height > top {
            frame = frame.child(block(r, p, chapter, i, laid, block_key(prefix, chapter, i)).absolute(0.0, y - top));
        }
    }
    let mut leaf = selectable(el().key(format!("{prefix}page")).w(spread.column).h(spread.height).child(frame));
    if let Some(float) = floating(r, chapter, |block, offset| {
        let y = column.tops.get(block)? + column.blocks.get(block)?.line_top(offset, r.look.line()) - top;
        (0.0..spread.height).contains(&y).then_some(y)
    }) {
        leaf = leaf.child(float);
    }
    leaf
}

/// Lets the reader select the text inside, and hears the selection when the drag ends.
fn selectable(e: El) -> El {
    e.selection_group(true)
        .selection_copy(|selection| Some(selection.text().replace('\u{a0}', " ").replace(super::flow::JOINER, "")))
        .on_selection_change(|s: &mut App, change, tx: &mut Tx| {
            let Some(r) = &mut s.reader else { return };
            // The menu appears on release, not during the drag.
            let picked = if change.dragging() { None } else { change.selection().and_then(|sel| r.pick(sel)) };
            if picked == r.picked {
                // A drag changes nothing until it ends. A press can be on a highlight, whose
                // menu the same press opens, so the view is drawn again after it.
                if change.dragging() {
                    tx.live_only();
                }
            } else {
                if picked.is_some() {
                    r.marked = None;
                }
                r.picked = picked;
                r.note = None;
            }
        })
}

/// The selection menu or the note field, under the line where the selection ends.
fn floating(r: &Reader, chapter: usize, line_top: impl Fn(usize, usize) -> Option<f32>) -> Option<El> {
    let line = r.look.line();
    let width = r.spread().column;
    if let Some(draft) = &r.note {
        let mark = r.highlights.iter().find(|h| h.id == draft.highlight)?;
        let y = (mark.start.chapter == chapter).then(|| line_top(mark.end.block, mark.end.offset)).flatten()?;
        return Some(row().absolute(0.0, y + line + 2.0).w(width).justify_center().raise().child(note_field(draft)));
    }
    if let Some(mark) = r.marked.and_then(|id| r.highlights.iter().find(|h| h.id == id)) {
        let y = (mark.end.chapter == chapter).then(|| line_top(mark.end.block, mark.end.offset.saturating_sub(1))).flatten()?;
        return Some(row().absolute(0.0, y + line + 2.0).w(width).justify_center().raise().child(pen_menu(r, Some(mark))));
    }
    let picked = r.picked.as_ref().filter(|picked| picked.end.chapter == chapter)?;
    let y = line_top(picked.end.block, picked.end.offset.saturating_sub(1))?;
    Some(row().absolute(0.0, y + line + 2.0).w(width).justify_center().raise().child(pen_menu(r, None)))
}

/// The menu over selected text, or over a highlight that was pressed: a colour, a stroke,
/// and what else can be done. Over a selection a colour makes the highlight. Over a
/// highlight the colours and the strokes change it, and the last item removes it.
fn pen_menu(r: &Reader, mark: Option<&Highlight>) -> El {
    let on = mark.map(|mark| mark.id);
    let (tint, stroke) = mark.map_or(r.pen, |mark| (mark.tint, mark.stroke));
    let colours = Tint::ALL.into_iter().map(|t| {
        tint_dot(t, (tint, stroke))
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                act(s, |r, lib, now| {
                    r.set_pen(lib, (t, stroke));
                    match on {
                        Some(id) => r.repen(lib, id, (t, stroke)),
                        None => drop(r.highlight(lib, now)),
                    }
                });
                if on.is_none() {
                    tx.clear_text_selection();
                }
            })
    });
    let strokes = Stroke::ALL.into_iter().map(|st| {
        stroke_letter(st, (tint, stroke)).on_press(move |s: &mut App| {
            act(s, |r, lib, _| {
                r.set_pen(lib, (tint, st));
                if let Some(id) = on {
                    r.repen(lib, id, (tint, st));
                }
            })
        })
    });
    let bar = ui::floating_bar(if on.is_some() { "highlight-menu" } else { "selection-menu" })
        .child(row().key("tints").role("group").px(4.0).children(colours))
        .child(bar_rule())
        .child(row().key("strokes").role("radiogroup").gap(2.0).children(strokes))
        .child(bar_rule());
    let Some(mark) = mark else {
        // While the Bible is on, a reference in the selected words opens there.
        let passage = r.picked.as_ref().filter(|_| r.bible.on).and_then(|picked| bible::reference::find(&picked.text));
        let under: Vec<i64> = r.picked.iter().flat_map(|picked| r.highlights.iter().filter(move |h| h.start.chapter == picked.start.chapter && h.start < picked.end && picked.start < h.end)).map(|h| h.id).collect();
        return bar.keeps_text_selection()
            .child(ui::bar_item("menu-note", "Add note").on_press_tx(|s: &mut App, tx: &mut Tx| {
                act(s, |r, lib, now| {
                    if let Some(id) = r.highlight(lib, now) {
                        r.note = Some(NoteDraft { highlight: id, edit: TextEdit::new("") });
                    }
                });
                tx.clear_text_selection();
                tx.focus("note", false);
            }))
            .child(ui::bar_item("menu-copy", "Copy").on_press_tx(|s: &mut App, tx: &mut Tx| {
                if let Some(picked) = s.reader.as_mut().and_then(|r| r.picked.take()) {
                    tx.copy(picked.text);
                }
                tx.clear_text_selection();
            }))
            .child(ui::bar_item("menu-look-up", "Look up").on_press_tx(|s: &mut App, tx: &mut Tx| {
                if let Some(picked) = s.reader.as_mut().and_then(|r| r.picked.take()) {
                    look_up(&picked.text, tx);
                }
                tx.clear_text_selection();
            }))
            // Text selected on a highlight is also a way to take the highlight off.
            .children((!under.is_empty()).then(|| ui::bar_item("menu-remove", "Remove highlight").on_press_tx(move |s: &mut App, tx: &mut Tx| {
                act(s, |r, lib, _| {
                    for id in &under {
                        r.remove_highlight(lib, *id);
                    }
                    r.picked = None;
                });
                tx.clear_text_selection();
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
        .child(ui::bar_item("menu-remove", "Remove").on_press(move |s: &mut App| act(s, |r, lib, _| r.remove_highlight(lib, id))))
        // A press anywhere else puts the menu away.
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            let outside = at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h;
            match s.reader.as_mut().filter(|_| outside) {
                Some(r) => r.marked = None,
                None => tx.live_only(),
            }
        })
}

/// A colour of the pen in a dark bar. The colour of the pen has a ring.
pub(crate) fn tint_dot(tint: Tint, pen: Pen) -> El {
    let day = Palette::day();
    let mut dot = el().size(16.0, 16.0).radius(8.0).fill(theme::tint(tint).0);
    if tint == pen.0 {
        dot = dot.box_shadow(theme::ring(2.0, day.ink)).box_shadow(theme::ring(3.5, day.wall));
    }
    ui::pressable(row().key(format!("tint-{}", tint.name())).role("button").label(format!("{} in {}", pen.1.name(), tint.name().to_lowercase())).size(26.0, 28.0).center().radius(5.0).child(dot))
}

/// A stroke of the pen in a dark bar. It shows on a letter, in the colour of the pen.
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

/// Opens the system dictionary on a Mac, and Wiktionary elsewhere.
fn look_up(words: &str, tx: &mut Tx) {
    let query: String = words.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
    if cfg!(target_os = "macos") {
        let _ = std::process::Command::new("open").arg(format!("dict://{}", query.replace(' ', "%20"))).spawn();
    } else {
        let _ = tx.open_url(&format!("https://en.wiktionary.org/wiki/{}", query.replace(' ', "_")));
    }
}

fn note_field(draft: &NoteDraft) -> El {
    let day = Palette::day();
    let input = rune::text_input(&draft.edit, face(13.0, 400.0, 16.0)).key("note").label("Note").placeholder("Write a note", day.label).color(day.ink)
        .w(280.0).single_line()
        .on_edit(|s: &mut App| match s.reader.as_mut().and_then(|r| r.note.as_mut()) {
            Some(draft) => &mut draft.edit,
            None => &mut s.search,
        })
        .on_submit(|s: &mut App, _| act(s, |r, lib, _| r.save_note(lib)));
    let save = ui::primary("note-save", "Save").on_press(|s: &mut App| act(s, |r, lib, _| r.save_note(lib)));
    let panel = row().key("note-field").padding(6.0).pl(12.0).gap(8.0).center_y().radius(8.0).fill(day.wall).child(input).child(save)
        .on_any_press(|s: &mut App, _, at, tx: &mut Tx| {
            if at.x < 0.0 || at.y < 0.0 || at.x > at.w || at.y > at.h {
                act(s, |r, lib, _| r.save_note(lib));
            } else {
                tx.live_only();
            }
        });
    theme::floating().into_iter().fold(panel, El::box_shadow).box_shadow(theme::ring(1.0, rune::oklcha(0.0, 0.0, 0.0, 0.07)))
}

/// A block of the book as an element: a chapter's title, a heading, a gap or a paragraph.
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
            // On a dark page a picture at full strength glares, so it is drawn a little back.
            let picture = el().role("button").label("Open the picture").size(*w, *h).pixels_fit(&r.picture(name, *w), SurfaceFit::Fill).clip_rounded(theme::RADIUS_COVER)
                .opacity(if p.dark { 0.88 } else { 1.0 })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App| {
                    if let Some(r) = &mut s.reader {
                        r.zoomed = Some(opened.clone());
                    }
                });
            row().key(key).w(width).h(laid.height).pt(ty.line).justify_center().items_start().child(picture)
        }
        Shape::Opening { label, title, italic, hang } => {
            memo(format!("blk-{key}-{chapter}-{index}"), (r.row.id, flow_rev, *p), || {
                let placed = |words: El| match laid.align {
                    Side::Center => words.align(Align::Center),
                    Side::End => words.align(Align::End),
                    Side::Start => words,
                };
                let mut head = col().key(key.clone()).w(width).h(laid.height);
                if !label.is_empty() {
                    head = head.child(placed(running_head(label, p).w_full()).h(LABEL_LINE).mb(LABEL_GAP));
                }
                let italic = italic.iter().map(|range| Span::new(range.start, range.end).italic()).collect();
                let mut words = rich(title.clone(), italic).font(ty.title()).color(p.ink).w_full().wrap();
                if *hang > 0.0 {
                    words = words.pl(*hang).text_indent(-*hang);
                }
                head.child(placed(words))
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
            memo(format!("blk-{key}-{chapter}-{index}"), (r.row.id, flow_rev, *p, marks_sig, mark_count), || {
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
                        Face::Caps => span.size(ty.caps()),
                        Face::Regular => span,
                    }
                });
                let rules = composed.links.iter().filter(|_| !heading).map(|(range, _)| Span::new(range.start, range.end).underline(p.leader));
                // The part of each highlight that is in this block, as a range of the text on screen.
                let source = &src_block.text;
                let marked: Vec<(std::ops::Range<usize>, &Highlight)> = if mark_count == 0 {
                    Vec::new()
                } else {
                    chapter_marks[..marks_end].iter().filter(|h| index <= h.end.block).filter_map(|h| {
                        let from = if h.start.block == index { h.start.offset } else { 0 };
                        let to = if h.end.block == index { h.end.offset } else { source.len() };
                        let range = composed.display_at(from)..composed.display_at(to);
                        (range.start < range.end).then_some((range, h))
                    }).collect()
                };
                let with = |stroke: Stroke| marked.iter().filter(move |(_, h)| h.stroke == stroke);
                let underlines = with(Stroke::Underline).map(|(range, h)| Span::new(range.start, range.end).underline(theme::tint(h.tint).1));
                let inset = if quote { ty.indent() } else { 0.0 };
                let font = if heading { ty.heading() } else if laid.small { ty.caption() } else { ty.body() };
                // The first line of a hanging indent starts in the room at the left of the others.
                let hung = if laid.marker.is_empty() { laid.hang } else { 0.0 };
                let mut words = rich(composed.display.clone(), spans.chain(rules).chain(underlines).collect()).font(font).color(p.ink)
                    .w(width - 2.0 * inset - laid.hang + hung).pl(hung).wrap_greedy().selectable(true).selection_color(p.selection());
                words = match laid.align {
                    Side::Center => words.align(Align::Center),
                    Side::End => words.align(Align::End),
                    Side::Start if ty.justify && !heading => words.justify(),
                    Side::Start => words,
                };
                // A link is underlined where it rests, except in a heading, which links back to the contents.
                for (range, target) in &composed.links {
                    words = words.link(Link::new(range.clone(), target.clone()).hover(LinkPaint::new().underline(p.ink)));
                }
                // A press on a highlight opens its menu. A link inside a highlight keeps its own press.
                for (range, mark) in marked.iter().filter(|(range, _)| !composed.links.iter().any(|(link, _)| link.start < range.end && range.start < link.end)) {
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
                // The ink over a band is the day's, so that the words stay dark on a dark page.
                let bands = with(Stroke::Marker).map(|(range, h)| TextHighlight::new(range.clone(), theme::tint(h.tint).0).radius(3.0).pad(2.0).vpad(0.0).color(Palette::day().ink));
                let words = words.text_highlights(bands).strikes(with(Stroke::Strike).map(|(range, h)| (range.start, range.end, Some(theme::tint(h.tint).1))));
                if heading {
                    el().key(key.clone()).w(width).pt(ty.line).child(words.key("words"))
                } else if !laid.marker.is_empty() {
                    let mut marker = text(&laid.marker).font(font).color(p.ink).w(laid.hang);
                    if let Some(target) = laid.marker_link.clone() {
                        marker = marker.role("link").cursor(Cursor::Pointer).on_press_tx(move |s: &mut App, tx: &mut Tx| follow(s, &target, tx));
                    }
                    row().key(key.clone()).w(width).px(inset).items_start().child(marker).child(words.key("words"))
                } else if quote {
                    el().key(key.clone()).w(width).px(inset).child(words.key("words"))
                } else {
                    words.key(key.clone())
                }
            })
        }
    }
}

/// Goes where a link in the text leads: to a place in the book, or out to the web.
fn follow(s: &mut App, target: &str, tx: &mut Tx) {
    if let Some(mark) = target.strip_prefix("mark:") {
        if let Some(r) = &mut s.reader {
            (r.marked, r.picked, r.note) = (mark.parse().ok(), None, None);
        }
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
    let offset = r.scroll.clone();
    let total = r.rows();
    let rows = selectable(col().key("rows").w_full().growth(GrowthSpec::default()))
        .virtual_rows_version(r.row.id)
        .virtual_rows(total + 1, r.look.line() * 4.0, move |s: &App, i| {
            let Some(r) = &s.reader else { return Cow::Owned(block_key("", 0, i)) };
            if i == r.rows() {
                return Cow::Borrowed("end");
            }
            let (chapter, block) = r.block_of(i);
            Cow::Owned(block_key("", chapter, block))
        }, scroll_row)
        .on_visible_rows(|s: &mut App, visible| {
            let now = s.time();
            let (Some(lib), Some(r)) = (&s.lib, &mut s.reader) else { return false };
            let before = r.standing_key();
            let ended = visible.end >= r.rows();
            if ended != r.ended {
                r.ended = ended;
                // The end of the book is kept at once: the book is finished.
                r.save(lib, now);
            }
            // A block the reader was sent to stays the place while it is in view, though the
            // end of the block before it shows above.
            if !visible.contains(&r.row_of(r.place.chapter, r.place.block)) {
                let (chapter, block) = r.block_of(visible.start.min(r.rows().saturating_sub(1)));
                r.place = Place { chapter, block, offset: 0 };
                // Each move through the scroll counts as reading. The place is kept when the book closes.
                r.log(lib, r.through(), now);
            }
            before != r.standing_key()
        });
    let sheet = col().key("page").grow(1.0).min_w(0.0).min_h(0.0).pt(SCROLL_TOP).child(rows).scroll(ScrollSpec::default())
        .on_scroll_offset(move |at: ScrollPos| offset.set(at.offset[1]))
        .on_wheel(|s: &mut App, _, tx: &mut Tx| {
            match s.reader.as_mut().filter(|r| r.auto) {
                Some(r) => r.pause(),
                None => tx.live_only(),
            }
            false
        });
    let body = row().grow(1.0).min_h(0.0).children(r.panel.map(|_| side_panel(r, p))).child(sheet).children(r.bible.open.then(|| bible::view::pane(r, p)));
    // Where the paged layout has running heads, the scroll says how far the reader has come.
    // The toolbar covers this band while it shows.
    let (through, left) = r.standing();
    let side = if r.panel.is_some() { SIDE } else { 0.0 };
    let head = row().key("standing").h(BAR_HEIGHT).pl(side + r.still_margin()).pr(r.still_margin()).justify_between().center_y().opacity(if r.zen { 0.0 } else { 1.0 })
        .child(running_head(through, p))
        .child(running_head(left, p));
    // While the Bible is open, the line under the toolbar stays when the toolbar goes, so
    // that the edge of the Bible ends on it.
    let head = if r.bible.open { head.border_sides([0.0, 0.0, 1.0, 0.0], p.hairline) } else { head };
    col().w_full().h_full().child(head).child(body)
}

/// A row of the scroll layout: one block, centred, with its notes in the margin.
fn scroll_row(s: &App, i: usize) -> El {
    let Some(r) = &s.reader else { return el() };
    let p = r.look.palette();
    let line = r.look.line();
    if i == r.rows() {
        // Under the last line of the book are a short rule and room, so that the end can come up
        // from the foot of the window.
        return col().key("end").w_full().h((r.window.get().1 * 0.45).max(240.0)).pt(2.0 * line).items_center().child(el().w(40.0).h(1.0).fill(p.leader));
    }
    let (chapter, index) = r.block_of(i);
    let column = r.column(chapter);
    let Some(laid) = column.blocks.get(index) else { return el() };
    let width = r.flow.borrow().ty.column;
    // The block's height holds the air under a paragraph or a caption, which the text alone does not.
    let mut cell = el().w(width).min_h(laid.height).child(block(r, &p, chapter, index, laid, "text".into()));
    let room = (r.window.get().0 - if r.panel.is_some() { SIDE } else { 0.0 } - r.bible_width() - width) / 2.0;
    if room >= 43.0 + 192.0 + 12.0 {
        let marks = r.chapter_highlights(chapter);
        let at = marks.partition_point(|h| h.start.block < index);
        for mark in marks[at..].iter().take_while(|h| h.start.block == index).filter(|h| !h.note.is_empty()) {
            let note = col().key(format!("note-{}", mark.id)).absolute(width + 43.0, laid.line_top(mark.start.offset, line) + 5.0).w(192.0).pl(12.0).gap(6.0)
                .border_sides([0.0, 0.0, 0.0, 3.0], theme::tint(mark.tint).1)
                .child(text(&mark.note).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap())
                .child(text(crate::views::day(mark.created)).font(face(12.0, 400.0, 16.0)).color(p.label));
            cell = cell.child(note);
        }
    }
    if let Some(float) = floating(r, chapter, |block, offset| (block == index).then(|| laid.line_top(offset, line))) {
        cell = cell.child(float);
    }
    // A new chapter starts after some air, except at the top of the book, and under the label
    // that numbers it.
    let lead = if index == 0 && chapter > 0 && !labels_next(&r.book, chapter - 1) { 3.0 * line } else { 0.0 };
    row().w_full().pt(lead).justify_center().child(cell)
}

fn side_panel(r: &Reader, p: &Palette) -> El {
    // The three lists are choices in a track, as the settings of the Aa panel are.
    let choice = |key: &'static str, name: &'static str, panel: Panel| {
        tab(key, name, r.panel == Some(panel), p).on_press(move |s: &mut App| {
            if let Some(r) = &mut s.reader {
                r.panel = Some(panel);
            }
        })
    };
    let list = match r.panel {
        Some(Panel::Bookmarks) => bookmarks(r, p),
        Some(Panel::Highlights) => marked(r, p),
        Some(Panel::Search) => found(r),
        _ => contents(r),
    };
    let mut side = col().key("side").w(SIDE).h_full().px(12.0).pt(16.0).gap(12.0).border_sides([0.0, 1.0, 0.0, 0.0], p.hairline);
    if r.panel != Some(Panel::Search) {
        side = side.child(row().key("tabs").role("tablist").padding(2.0).radius(RADIUS_CONTROL).fill(p.track)
            .child(choice("tab-contents", "Contents", Panel::Contents))
            .child(choice("tab-bookmarks", "Bookmarks", Panel::Bookmarks))
            .child(choice("tab-highlights", "Highlights", Panel::Highlights)));
    }
    let side = side.child(col().w_full().grow(1.0).min_h(0.0).child(list).scroll(ScrollSpec::default()));
    if r.look.pages() { el().h_full().pt(BAR_HEIGHT).child(side) } else { side }
}

/// One of three lists to choose from, in a track over them.
pub(crate) fn tab(key: &'static str, name: &'static str, on: bool, p: &Palette) -> El {
    let cell = row().key(key).role("tab").checked(on).focusable(true).w_frac(1.0 / 3.0).h(28.0).center().radius(4.0).child(ui::label(name, p).color(if on { p.ink } else { p.label }));
    if on { cell.fill(p.segment) } else { cell }
}

fn go_to(place: Place) -> impl Fn(&mut App, &mut Tx) {
    move |s: &mut App, tx: &mut Tx| {
        if s.reader.as_ref().is_some_and(|r| r.look.pages()) {
            tx.instant();
        }
        act(s, |r, lib, now| {
            r.go(place);
            r.save(lib, now);
        });
    }
}

/// An entry of the contents.
struct Entry<'a> {
    /// The number of the chapter, where the list has a column of them. It is empty for an
    /// entry that has no number.
    number: Option<String>,
    name: &'a str,
    page: Option<usize>,
    /// The reader is in this part of the book.
    here: bool,
    /// The entry has entries of its own under it, as "Part I" has its chapters.
    part: bool,
    depth: usize,
}

/// A row of the contents: a number, a name, the leader and a page. A long name goes on to
/// the next line. A part is a label over its chapters.
fn contents_row(key: String, entry: Entry, p: &Palette) -> El {
    let figures = tabular(face(12.0, 400.0, 16.0));
    let page = text(entry.page.map(|n| n.to_string()).unwrap_or_default()).font(figures).color(p.label);
    let line = row().role("link").min_h(32.0).px(8.0).py(8.0).gap(8.0).items_start().radius(RADIUS_CONTROL);
    let line = if entry.here { line.fill(p.plinth) } else { line.hover_fill(p.hover()) };
    let name = entry.name.replace('\n', " ");
    if entry.part {
        let label = text(name).font(small_caps(tracked(face(13.0, 500.0, 16.0), 0.06))).color(p.label).shrink().truncate();
        return el().key(key).w_full().pt(8.0).child(line.key("part").child(label).child(el().grow(1.0)).child(page));
    }
    // Where the entries have no numbers, an entry under another stands in from it.
    let step = if entry.number.is_some() { 0.0 } else { 14.0 * entry.depth.min(3) as f32 };
    line.key(key).pl(8.0 + step)
        .children(entry.number.map(|number| text(number).font(figures).color(p.label).w(18.0)))
        .child(text(name).font(face(13.0, if entry.here { 500.0 } else { 400.0 }, 16.0)).color(p.ink).shrink().wrap().max_lines(3))
        .child(ui::leader(p).mt(4.0))
        .child(page)
}

fn contents(r: &Reader) -> El {
    col()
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
                let is_laid = r.flow.borrow().laid(entry.chapter).is_some();
                let page = is_laid.then(|| r.page_number(place));
                memo(format!("toc-{i}"), (r.row.id, page, here, p), || {
                    let (number, parsed_name) = &r.toc_parsed[i];
                    let number = r.toc_has_numbers.then(|| number.map(|n| n.to_string()).unwrap_or_default());
                    let name = if parsed_name.is_empty() { entry.title.as_str() } else { parsed_name.as_str() };
                    let part = r.book.toc.get(i + 1).is_some_and(|next| next.depth > entry.depth);
                    contents_row(format!("toc-{i}"), Entry { number, name, page, here, part, depth: entry.depth }, &p).on_press_tx(go_to(place))
                })
            },
        )
}

fn empty_list(words: &str, p: &Palette) -> El {
    text(words).font(face(13.0, 400.0, 19.0)).color(p.label).w_full().wrap().px(8.0).py(8.0)
}

fn bookmarks(r: &Reader, p: &Palette) -> El {
    if r.bookmarks.is_empty() {
        return col().w_full().child(empty_list("No bookmarks yet. Bookmark in the toolbar marks the page you are on.", p));
    }
    col().key("bookmarks").w_full().children(r.bookmarks.iter().map(|mark| {
        let id = mark.id;
        // The part of the book over the page and the day: two bookmarks in one chapter differ in those.
        let page = format!("Page {}", mark.page);
        let (name, at) = if mark.label.is_empty() { (page, String::new()) } else { (mark.label.clone(), format!("{page} · ")) };
        col().key(format!("bookmark-{id}")).role("link").px(8.0).py(8.0).gap(2.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
            .child(ui::name(name, p).w_full().wrap().max_lines(2))
            .child(text(format!("{at}{}", crate::views::day(mark.created))).font(tabular(face(12.0, 400.0, 16.0))).color(p.label))
            .on_press_tx(go_to(mark.place))
            .on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
                tx.popup_menu(PopupMenu::new().item(PopupItem::new("remove", "Remove bookmark")), press, move |s: &mut App, picked, _| {
                    if picked.is_some() {
                        act(s, |r, lib, _| {
                            if lib.db.delete_bookmark(id).is_ok() {
                                r.bookmarks.retain(|b| b.id != id);
                            }
                        });
                    }
                });
            })
    }))
}

fn marked(r: &Reader, p: &Palette) -> El {
    if r.highlights.is_empty() {
        return col().w_full().child(empty_list("No highlights yet. Select some text to make one.", p));
    }
    col()
        .key("marked")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows(
            r.highlights.len(),
            84.0,
            |s: &App, i| {
                let id = s.reader.as_ref().and_then(|r| r.highlights.get(i)).map_or(i as i64, |m| m.id);
                Cow::Owned(format!("mark-{id}"))
            },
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
                let place = row().gap(6.0).center_y()
                    .child(el().size(8.0, 8.0).radius(4.0).fill(theme::tint(mark.tint).1))
                    .child(text(format!("{} · page {}", mark.label, mark.page)).font(tabular(face(12.0, 400.0, 16.0))).color(p.label).grow(1.0).min_w(0.0).truncate());
                cell.child(place)
                    .on_press_tx(go_to(mark.start))
                    .on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
                        let colours = Tint::ALL.into_iter().fold(PopupMenu::new(), |menu, t| menu.item(PopupItem::new(format!("tint:{}", t as u8), t.name()).checked(t == pen.0)));
                        let strokes = Stroke::ALL.into_iter().fold(PopupMenu::new(), |menu, st| menu.item(PopupItem::new(format!("stroke:{}", st as u8), st.name()).checked(st == pen.1)));
                        let menu = PopupMenu::new().item(PopupItem::new("note", "Edit note…")).submenu("Colour", colours).submenu("Style", strokes).separator().item(PopupItem::new("remove", "Remove highlight"));
                        tx.popup_menu(menu, press, move |s: &mut App, picked, _| act(s, |r, lib, _| match picked.as_deref().map(|picked| picked.split_once(':').unwrap_or((picked, ""))) {
                            Some(("remove", _)) => r.remove_highlight(lib, id),
                            Some(("tint", n)) => r.repen(lib, id, (n.parse().ok().and_then(|n: usize| Tint::ALL.get(n).copied()).unwrap_or(pen.0), pen.1)),
                            Some(("stroke", n)) => r.repen(lib, id, (pen.0, n.parse().ok().and_then(|n: usize| Stroke::ALL.get(n).copied()).unwrap_or(pen.1))),
                            Some(_) => {
                                if let Some(mark) = r.highlights.iter().find(|h| h.id == id) {
                                    r.note = Some(NoteDraft { highlight: id, edit: TextEdit::new(mark.note.clone()) });
                                    let start = mark.start;
                                    r.go(start);
                                }
                            }
                            None => {}
                        }));
                    })
            },
        )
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
                        .grow(1.0).min_w(0.0).single_line().autofocus()
                        .on_edit(|s: &mut App| match &mut s.reader {
                            Some(r) => &mut r.find,
                            None => &mut s.search,
                        })
                        .on_submit(|s: &mut App, _| {
                            if let Some(r) = &mut s.reader {
                                r.search();
                            }
                        });
                    let field = row().h(32.0).mx(8.0).pl(34.0).pr(10.0).center_y().radius(RADIUS_CONTROL).box_shadow(theme::inner_edge(p.field_edge())).child(input).child(ui::search_icon(p.label).absolute(10.0, 8.0));
                    let count = match (r.found.len(), r.find.text.trim().is_empty()) {
                        (_, true) => "Press Return to search.".to_string(),
                        (0, false) => "Nothing found.".to_string(),
                        (n, false) => crate::views::plural(n, "place", "places"),
                    };
                    return col().w_full().gap(8.0).pb(8.0).child(field).child(text(count).font(tabular(face(12.0, 400.0, 16.0))).color(p.label).px(8.0));
                }
                let Some(hit) = r.found.get(i - 1) else { return el() };
                col().key(format!("found-{}", i - 1)).px(8.0).py(8.0).gap(4.0).radius(RADIUS_CONTROL).hover_fill(p.hover())
                    .child(text(&hit.snippet).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap().max_lines(3))
                    .child(text(&hit.label).font(face(12.0, 400.0, 16.0)).color(p.label).w_full().truncate())
                    .on_press_tx(go_to(hit.place))
            },
        )
}

/// The panel the Aa button opens: paper, typeface, size, spacing, margins and layout.
fn appearance(r: &Reader, p: &Palette) -> El {
    let look = r.look;
    // The night swatch's letters are a shade lighter than the night page's own ink.
    let night = Palette { ink: theme::rgb(0xE8E8E8), ..Palette::night() };
    let papers = [(Paper::White, "White", Palette::day()), (Paper::Paper, "Paper", Palette::paper()), (Paper::Dusk, "Dusk", Palette::dusk()), (Paper::Night, "Night", night)];
    let swatches = row().gap(12.0).children(papers.into_iter().map(|(paper, name, tone)| {
        let on = look.paper == paper;
        let tile = row().w_full().h(44.0).center().radius(6.0).fill(tone.wall).child(text("Aa").font(face(17.0, 400.0, 20.0)).color(tone.ink));
        let tile = if on { tile.box_shadow(theme::ring(2.0, p.panel)).box_shadow(theme::ring(4.0, p.ink)) } else { tile.box_shadow(theme::inner_edge(p.field_edge())) };
        col().key(name).role("radio").checked(on).grow(1.0).gap(6.0).items_center()
            .child(tile)
            .child(text(name).font(face(12.0, 400.0, 16.0)).color(if on { p.ink } else { p.label }))
            // A theme change applies at once, with no fade.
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
        if offered { tile.on_press(move |s: &mut App| restyle(s, |r| r.look.font = font)) } else { tile.opacity(0.4).inert().help("This book has no typeface of its own") }
    }));
    let share = (look.size - SIZES.0) / (SIZES.1 - SIZES.0);
    let track = row().key("size").role("slider").label("Type size").range_value(f64::from(look.size), f64::from(SIZES.0), f64::from(SIZES.1)).grow(1.0).h(24.0).center_y().focusable(true)
        // The knob is 14 wide, so the filled part stops short of the end to keep it on the track.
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
        row().key(key).role("switch").label(name).checked(on).focusable(true).w(34.0).h(20.0).padding(2.0).radius(10.0)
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

/// The edge, the shadow and the arrival of a panel that floats over the page.
pub(crate) fn float_panel(panel: El, p: &Palette) -> El {
    let panel = if p.dark { panel.box_shadow(theme::panel_ring()) } else { theme::floating().into_iter().fold(panel.box_shadow(theme::ring(1.0, rune::oklcha(0.0, 0.0, 0.0, 0.07))), El::box_shadow) };
    panel.transition(rune::Transition::scale(0.97).combined(rune::Transition::opacity()))
        .transition_motion(rune::Curve::tween(0.15, rune::Easing::EASE_OUT), rune::Curve::tween(0.12, rune::Easing::EASE_OUT))
}

/// Three choices in a track, in the reader's own colours.
fn choices(key: &'static str, names: [&'static str; 3], chosen: usize, p: &Palette, pick: impl Fn(&mut Reader, usize) + Copy + 'static) -> El {
    row().key(key).role("radiogroup").padding(2.0).radius(6.0).fill(p.track).children(names.into_iter().enumerate().map(|(i, name)| {
        let on = i == chosen;
        let item = row().key(name).role("radio").checked(on).focusable(true).h(28.0).px(10.0).center_y().radius(4.0)
            .child(text(name).font(face(12.0, 500.0, 16.0)).color(if on { p.ink } else { p.label }))
            .on_press(move |s: &mut App| restyle(s, |r| pick(r, i)));
        if on { item.fill(p.segment) } else { item }
    }))
}

/// A selection or a mark names its block by the keys on the way to it.
pub fn block_in(path: &str) -> Option<(usize, usize)> {
    path.rsplit('/').find_map(parse_key)
}
