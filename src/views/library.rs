use super::{copying, cover, day, megabytes, notice, plural, time_left};
use crate::actions;
use crate::library::db::{BookId, BookRow, Highlight, Status};
use crate::state::{App, Backup, Carried, Nav, Sheet, Sort, SortBy};
use crate::theme::{self, Palette, RADIUS_SHEET, face, italic, tabular, tracked};
use crate::ui;
use rune::memo::memo;
use rune::{Drag, El, GrowthSpec, Key, KeyEvent, Phase, Pick, Picked, PopupItem, PopupMenu, ScrollSpec, Shadow, Span, TextCase, Tx, col, el, rich, row, text};
use std::borrow::Cow;

pub fn view(s: &App) -> El {
    let p = Palette::day();
    let content = match (&s.nav, s.data.books.is_empty()) {
        (Nav::Highlights, _) => highlights(s, &p),
        (Nav::Text, _) => super::passages::page(s, &p),
        (Nav::Stats, _) => super::stats::page(s, &p),
        (_, true) => empty(s, &p),
        (_, false) if s.table => table(s, &p),
        (_, false) => covers(s, &p),
    };
    let page = row().grow(1.0).min_w(0.0).h_full().radius(RADIUS_SHEET).continuous_corners().fill(p.wall).child(content);
    let page = theme::page().into_iter().fold(page, El::box_shadow);
    row().key("library").w_full().h_full().fill(p.plinth).child(sidebar(s, &p)).child(row().grow(1.0).min_w(0.0).h_full().py(PAGE_INSET).pr(PAGE_INSET).child(page))
}

const PAGE_INSET: f32 = 6.0;

fn sidebar(s: &App, p: &Palette) -> El {
    let backup = s.backup();
    let backup_key = match &backup {
        Backup::Off => (0u8, 0i64, String::new()),
        Backup::Saving => (1, 0, String::new()),
        Backup::Saved(None) => (2, 0, String::new()),
        Backup::Saved(Some(at)) => (3, *at, super::stamp(*at, s.time())),
        Backup::Failed(why) => (4, 0, why.clone()),
    };
    let left_out = s.left_out();
    let root_path = s.lib.as_ref().map(|l| l.root.as_path());
    let reading = s.text.as_ref().map(|t| t.reading()).filter(|r| r.done < r.total).map(|r| (r.done, r.total));
    let over = s.carried.as_ref().and_then(|carried| carried.over.as_deref());
    memo("sidebar", (s.data_rev, &s.nav, &s.folded, &backup_key, &left_out, root_path, reading, over), || {
        let entry = |key: String, name: &str, nav: Nav| {
            let count = match nav {
                Nav::Stats => super::stats::hours_from_seconds(s.index.total_read_seconds),
                _ => s.nav_count(&nav).to_string(),
            };
            let target = nav.clone();
            ui::nav_row(key, name, count, s.nav == nav, p).on_press(move |s: &mut App| s.go(target.clone()))
        };
        let places = col()
            .child(entry("nav-library".into(), "Library", Nav::All))
            .child(entry("nav-reading".into(), "Reading now", Nav::Reading))
            .child(entry("nav-want".into(), "Want to read", Nav::Want))
            .child(entry("nav-finished".into(), "Finished", Nav::Finished))
            .child(entry("nav-highlights".into(), "Highlights", Nav::Highlights))
            .child(text_entry(s, reading, p))
            .child(entry("nav-stats".into(), "Statistics", Nav::Stats));
        let section = |title: &'static str, count: usize, build_rows: &dyn Fn() -> Vec<El>| {
            let folded = s.folded.contains(title);
            let head = ui::focusable(row().key(format!("section-{title}")).role("button").label(title).expanded(!folded)).focus_ring(2.0, -2.0, p.ink).h(28.0).px(8.0).gap(8.0).center_y().radius(theme::RADIUS_CONTROL).hover_fill(p.hover())
                .child(text(title).font(italic(12.0, 16.0)).color(p.label).grow(1.0))
                .children(folded.then(|| text(count.to_string()).font(tabular(face(12.0, 400.0, 16.0))).color(p.label)))
                .child(ui::fold_mark(folded, p.label))
                .on_press(move |s: &mut App| s.fold(title));
            col().child(head).children(if folded { Vec::new() } else { build_rows() })
        };
        let mut lists = col().gap(24.0);
        if !s.data.shelves.is_empty() {
            lists = lists.child(section("Shelves", s.data.shelves.len() + 1, &|| {
                let takes_books = |row: El, shelf: &str| {
                    let row = row.data(OnShelf(shelf.into()));
                    if over == Some(shelf) { row.box_shadow(Shadow { inset: true, ..theme::ring(2.0, p.ink) }) } else { row }
                };
                let rows = s.data.shelves.iter().map(|shelf| takes_books(entry(format!("shelf-{shelf}"), shelf, Nav::Shelf(shelf.clone())), shelf));
                let loose = takes_books(entry("no-shelf".into(), NO_SHELF, Nav::Shelf(String::new())), "");
                rows.chain([loose]).collect()
            }));
        }
        if !s.data.searches.is_empty() {
            lists = lists.child(section("Saved searches", s.data.searches.len(), &|| {
                s.data.searches.iter().map(|saved| {
                    let id = saved.id;
                    entry(format!("search-{id}"), &saved.name, Nav::Search(id)).on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
                        let menu = PopupMenu::new().item(PopupItem::new("delete", "Delete saved search"));
                        tx.popup_menu(menu, press, move |s: &mut App, picked, _| {
                            if picked.is_some() {
                                actions::delete_search(s, id);
                            }
                        });
                    })
                }).collect()
            }));
        }
        if !s.index.series.is_empty() {
            lists = lists.child(section("Series", s.index.series.len(), &|| {
                s.index.series.iter().map(|(series, _)| entry(format!("series-{series}"), series, Nav::Series(series.clone()))).collect()
            }));
        }
        let summary = if s.data.books.is_empty() { if s.data.unread { "Could not be read" } else { "Empty" }.to_string() } else { format!("{}, {}", plural(s.data.books.len(), "book", "books"), megabytes(s.size())) };
        let root = s.lib.as_ref().map(|l| s.tilde(&l.root)).unwrap_or_default();
        let foot = ui::focusable(col().key("folder").role("button")).focus_ring(2.0, -2.0, p.ink).px(20.0)
            .child(text(root).font(face(12.0, 400.0, 17.0)).color(p.ink).truncate_middle())
            .child(text(summary).font(tabular(face(12.0, 400.0, 17.0))).color(p.label))
            .on_press_tx(|s: &mut App, tx: &mut Tx| actions::show_folder(s, tx));
        let (stands, colour) = match &backup {
            Backup::Off => ("off".to_string(), p.label),
            Backup::Saving => ("saving…".to_string(), p.label),
            Backup::Saved(None) => ("on".to_string(), p.label),
            Backup::Saved(Some(_)) => (backup_key.2.clone(), p.label),
            Backup::Failed(_) => ("failed".to_string(), theme::ribbon()),
        };
        let hint = match &backup {
            Backup::Off => "Back up the library to GitHub",
            Backup::Saving => "The library is on its way to GitHub",
            Backup::Saved(_) => "Back up now",
            Backup::Failed(_) => "See why the backup failed",
        };
        let backup_row = row().key("backup").role("button").label("Backup").help(hint).h(32.0).px(8.0).gap(8.0).center_y().radius(theme::RADIUS_CONTROL).hover_fill(p.hover())
            .child(ui::name("Backup", p))
            .child(ui::leader(p))
            .child(text(stands).font(tabular(face(12.0, 400.0, 16.0))).color(colour))
            .focus_ring(2.0, -2.0, p.ink)
            .on_press(|s: &mut App| match s.backup() {
                Backup::Off => actions::ask_backup(s),
                Backup::Failed(why) => s.sheet = Some(Sheet::BackupFailed(why)),
                Backup::Saving => {}
                Backup::Saved(_) => {
                    s.back_up_soon();
                }
            });
        let too_large = match left_out.as_slice() {
            [] => None,
            [file] => Some(format!("Not in the backup, because it is larger than 95 MB: {file}")),
            files => Some(format!("{} files are not in the backup, because they are larger than 95 MB: {}", files.len(), files.join(", "))),
        };
        let too_large = too_large.map(|words| text(words).key("left-out").font(face(12.0, 400.0, 16.0)).color(p.label).wrap_anywhere().max_lines(5).help_when_truncated(left_out.join("\n")).px(20.0).pb(4.0));
        let rule = el().h(1.0).mx(8.0).mb(4.0).fill(p.hairline);
        let side = col().key("sidebar").w(232.0).h_full().py(20.0).gap(24.0).fill(p.plinth)
            .child(row().h(12.0).window_drag())
            .child(places.px(12.0))
            .child(lists.px(12.0).scroll(ScrollSpec::default()).grow(1.0).min_h(0.0));
        side.child(col().gap(4.0).child(col().px(12.0).child(rule).child(ui::pressable(backup_row))).children(too_large).child(foot)).on_secondary_press(|_: &mut App, press, tx: &mut Tx| {
            let menu = PopupMenu::new().item(PopupItem::new("shelf", "New shelf…"));
            tx.popup_menu(menu, press, |s: &mut App, picked, _| {
                if picked.is_some() {
                    actions::name_shelf(s, Vec::new());
                }
            });
        })
    })
}

fn text_entry(s: &App, reading: Option<(usize, usize)>, p: &Palette) -> El {
    let count = reading.map_or(String::new(), |(done, total)| format!("{done} of {total}"));
    ui::nav_row("nav-text".into(), "Search the text", count, s.nav == Nav::Text, p).on_press_tx(|s: &mut App, tx: &mut Tx| {
        s.go(Nav::Text);
        tx.focus("text-input", false);
    })
}

const NO_SHELF: &str = "Not on a shelf";

/// The shelf of a row in the sidebar.
struct OnShelf(String);

fn shelf_of(picked: Option<Picked>) -> Option<String> {
    picked?.data::<OnShelf>().map(|shelf| shelf.0.clone())
}

fn with_ticked(s: &App, id: BookId) -> Vec<BookId> {
    if s.selected.contains(&id) { s.selected.iter().copied().collect() } else { vec![id] }
}

/// A drag of this element carries its book, or all of the ticked books, to a shelf in the sidebar.
fn carries(e: El, id: BookId) -> El {
    e.on_drag(move |s: &mut App, drag: &mut Drag, tx: &mut Tx| {
        // Rune takes a shorter move as a press.
        const PRESS: f32 = 4.0;
        let [x, y] = drag.window_point();
        let pick = Pick::new().interactive(true);
        if drag.phase == Phase::Up {
            if let Some(carried) = s.carried.take()
                && !drag.cancelled()
            {
                tx.element_at_with(x, y, pick, move |s: &mut App, picked, _| {
                    if let Some(shelf) = shelf_of(picked) {
                        actions::shelve(s, &carried.books, &shelf);
                    }
                });
            }
        } else if s.carried.is_some() || drag.dx.hypot(drag.dy) > PRESS {
            let books = s.carried.take().map_or_else(|| with_ticked(s, id), |carried| carried.books);
            s.carried = Some(Carried { books, at: [x, y], over: None });
            tx.element_at_with(x, y, pick, |s: &mut App, picked, _| {
                if let Some(carried) = &mut s.carried {
                    carried.over = shelf_of(picked);
                }
            });
        }
    })
}

/// The books beside the pointer during a drag.
pub fn carried(s: &App) -> Option<El> {
    let carried = s.carried.as_ref()?;
    let book = s.book(*carried.books.first()?)?;
    let [x, y] = carried.at;
    let count = carried.books.len();
    let badge = (count > 1).then(|| {
        row().absolute(40.0, -8.0).h(20.0).min_w(20.0).px(6.0).justify_center().center_y().radius(10.0).fill(theme::ribbon())
            .child(text(count.to_string()).font(tabular(face(11.0, 500.0, 14.0))).color(Palette::day().wall))
    });
    Some(el().key("carried").absolute(x + 12.0, y + 12.0).size(52.0, 78.0).child(cover(s, book, 52.0, 78.0, true)).children(badge).inert())
}

fn shelf_filter(s: &App, p: &Palette) -> El {
    let name = match s.shelf.as_deref() {
        None => "All shelves",
        Some("") => NO_SHELF,
        Some(shelf) => shelf,
    };
    ui::word("shelf-filter", name, false, p).gap(6.0).child(ui::chevron(p.ink)).on_press_tx(|s: &mut App, tx: &mut Tx| {
        let shelves = s.data.shelves.iter().map(|shelf| (format!("shelf:{shelf}"), shelf.clone()));
        let options: Vec<(String, String)> = [("all".into(), "All shelves".into()), ("shelf:".into(), NO_SHELF.into())].into_iter().chain(shelves).collect();
        let chosen = s.shelf.as_ref().map_or("all".into(), |shelf| format!("shelf:{shelf}"));
        tx.popup_menu(PopupMenu::picker(options, &chosen), "shelf-filter", |s: &mut App, picked, _| {
            if let Some(picked) = picked.as_deref() {
                s.narrow(picked.strip_prefix("shelf:").map(str::to_string));
            }
        });
    })
}

fn add_books(s: &App) -> El {
    match copying(s) {
        Some(words) => ui::primary("add", words).opacity(0.55).inert(),
        None => ui::button("add", "Add books", s).on_press_tx(|_: &mut App, tx: &mut Tx| actions::pick_books(tx)),
    }
}

fn toolbar(s: &App, p: &Palette, hint: &'static str, width: f32, right: El) -> El {
    let mut left = row().gap(12.0).center_y().child(ui::search_field("search", &s.search, hint, width, |s| &mut s.search));
    if !s.data.shelves.is_empty() && !matches!(s.nav, Nav::Shelf(_)) {
        left = left.child(shelf_filter(s, p));
    }
    if !s.search.text.trim().is_empty() && !s.data.books.is_empty() {
        left = left.child(ui::word("save-search", "Save search", false, p).on_press(actions::name_search));
    }
    let tools = row().key("toolbar").h(32.0).justify_between().center_y().window_drag().child(left).child(right);
    col().gap(12.0).child(tools).children(notice(s))
}

fn layout_and_add(s: &App) -> El {
    let layout = ui::segments("layout", ["Covers", "Table"], usize::from(s.table), |s, i| s.set_table(i == 1));
    row().gap(12.0).center_y().child(layout).child(add_books(s)).child(ui::button("find-books", "Find books…", s).on_press(actions::find_books))
}

pub(super) fn main(key: &'static str, gap: f32) -> El {
    col().key(key).grow(1.0).min_w(0.0).h_full().pl(56.0).pr(56.0 - PAGE_INSET).pt(20.0 - PAGE_INSET).gap(gap)
}

/// Keeps the width of this element as the width of the page.
pub(super) fn measured(e: El) -> El {
    e.on_layout(|s: &mut App, [_, _, w, _]| {
        if w > 0.0 && (s.page_width.get() - w).abs() > 1.0 {
            s.page_width.set(w);
        }
    })
}

fn empty(s: &App, p: &Palette) -> El {
    let root = s.lib.as_ref().map(|l| s.tilde(&l.root)).unwrap_or_default();
    let or_open = if cfg!(target_os = "macos") { ", or open one from Finder" } else { "" };
    let (title, more) = if s.data.unread {
        ("Ribbon could not read your books.", format!("The files are still in {root}. Quit Ribbon and open it again."))
    } else {
        ("No books yet.", format!("Drop EPUB, MOBI, AZW3 or FB2 files on this window{or_open}. Ribbon copies each book into {root} and leaves the original where it was."))
    };
    let words = col().gap(12.0)
        .child(text(title).font(tracked(face(30.0, 400.0, 36.0), -0.015)).color(p.ink))
        .child(text(more).font(face(15.0, 400.0, 24.0)).color(p.ink).w_full().wrap());
    let buttons = row().gap(12.0)
        .child(ui::primary("add-first", "Add books…").on_press_tx(|_: &mut App, tx: &mut Tx| actions::pick_books(tx)))
        .child(ui::button("show-folder", "Show the folder", s).on_press_tx(|s: &mut App, tx: &mut Tx| actions::show_folder(s, tx)));
    main("empty", 40.0)
        .child(toolbar(s, p, "Search your library", 320.0, add_books(s)))
        .child(col().w_full().max_w(520.0).h(264.0).gap(24.0).justify_center().child(words).child(buttons))
}

/// Other books need a new key, so that the list starts at its top.
fn list_key(s: &App) -> String {
    format!("books-{:?}-{:?}-{}", s.nav, s.shelf, s.search.text)
}

fn cover_cols(width: f32) -> usize {
    ((width + 32.0) / (156.0 + 32.0)).floor().max(1.0) as usize
}

fn covers(s: &App, p: &Palette) -> El {
    let (shown, shown_rev, hero) = s.shown_with_hero();
    let rest_count = shown.len() - usize::from(hero.is_some());
    let cols = cover_cols(s.page_width.get());
    let grid_rows = rest_count.div_ceil(cols);
    let header_rows = if hero.is_some() { 2 } else { 1 };
    let total_rows = header_rows + grid_rows;
    let hero_id = hero.map(|(_, i)| s.data.books[i].id);
    let version = (shown_rev, cols, hero_id);
    let list = measured(col().key("grid"))
        .w_full()
        .pb(56.0)
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(version)
        .virtual_rows(
            total_rows,
            318.0,
            move |s: &App, i| {
                let (shown, _, hero) = s.shown_with_hero();
                let header = if hero.is_some() { 2 } else { 1 };
                if hero.is_some() && i == 0 {
                    return Cow::Borrowed("hero");
                }
                if i + 1 == header {
                    return Cow::Borrowed("sort-bar");
                }
                let r = i - header;
                let cols = cover_cols(s.page_width.get());
                let first_pos = r * cols;
                let shown_pos = match hero {
                    Some((hp, _)) if first_pos >= hp => first_pos + 1,
                    _ => first_pos,
                };
                let first_id = shown.get(shown_pos).map_or(r as i64, |&idx| s.data.books[idx].id);
                Cow::Owned(format!("crow-{cols}-{r}-{first_id}"))
            },
            |s: &App, i| cover_virtual_row(s, i),
        );
    // The scroll area cuts off what is outside it, so it has room for the focus rings.
    let scroll = col()
        .key(list_key(s))
        .px(4.0)
        .mx(-4.0)
        .grow(1.0)
        .min_h(0.0)
        .child(list)
        .scroll(ScrollSpec::default());
    let mut covers = main("covers", 40.0)
        .child(toolbar(s, p, "Search your library", 320.0, layout_and_add(s)))
        .child(scroll);
    if !s.selected.is_empty() {
        covers = covers.child(row().pin(Some(0.0), None, Some(0.0), Some(44.0)).justify_center().child(bulk_bar(s)));
    }
    covers
}

fn cover_virtual_row(s: &App, i: usize) -> El {
    let p = Palette::day();
    let (shown, _, hero) = s.shown_with_hero();
    let header = if hero.is_some() { 2 } else { 1 };
    if let Some((_, hero_idx)) = hero
        && i == 0
    {
        let book = &s.data.books[hero_idx];
        return memo("hero", (s.data_rev, book.id, s.selected.contains(&book.id)), || col().key("hero").w_full().pb(40.0).child(continue_reading(s, book, &p)));
    }
    if i + 1 == header {
        let sort = ui::focusable(row().key("sort").role("button").label(format!("Sort: {}", sort_name(s.sort())))).radius(theme::RADIUS_CONTROL).focus_ring(2.0, 2.0, p.ink).h(20.0).gap(6.0).center_y()
            .child(text(sort_name(s.sort())).font(face(13.0, 500.0, 20.0)).color(p.ink))
            .child(ui::chevron(p.ink))
            .on_press_tx(|s: &mut App, tx: &mut Tx| {
                let in_series = matches!(s.nav, Nav::Series(_));
                let names = in_series.then_some(("series", "Series order")).into_iter().chain([("opened", "Recently opened"), ("added", "Recently added"), ("title", "Title"), ("author", "Author")]);
                let chosen = names.clone().find(|n| n.1 == sort_name(s.sort())).map_or("opened", |n| n.0);
                tx.popup_menu(PopupMenu::picker(names, chosen), "sort", move |s: &mut App, picked, _| {
                    let sort = match picked.as_deref() {
                        Some("series") => Sort { by: SortBy::Series, down: false },
                        Some("added") => Sort { by: SortBy::Added, down: true },
                        Some("title") => Sort { by: SortBy::Title, down: false },
                        Some("author") => Sort { by: SortBy::Author, down: false },
                        Some(_) => Sort { by: SortBy::Opened, down: true },
                        None => return,
                    };
                    if in_series { s.series_sort = sort } else { s.grid_sort = sort }
                });
            });
        return row().w_full().pb(20.0).items_start().child(sort);
    }
    let r = i - header;
    let cols = cover_cols(s.page_width.get());
    let rest_count = shown.len() - usize::from(hero.is_some());
    let last_row = r + 1 >= rest_count.div_ceil(cols);
    let start = r * cols;
    let end = (start + cols).min(rest_count);
    let mut line = row().w_full().gap(32.0);
    if !last_row {
        line = line.pb(36.0);
    }
    for k in start..end {
        let shown_pos = match hero {
            Some((hp, _)) if k >= hp => k + 1,
            _ => k,
        };
        let book = &s.data.books[shown[shown_pos]];
        let id = book.id;
        let on = s.selected.contains(&id);
        line = line.child(memo(format!("book-{id}"), (s.data_rev, on), || tile(s, book, &p)));
    }
    line
}

fn sort_name(sort: Sort) -> &'static str {
    match sort.by {
        SortBy::Added => "Recently added",
        SortBy::Title => "Title",
        SortBy::Author => "Author",
        SortBy::Series => "Series order",
        _ => "Recently opened",
    }
}

fn continue_reading(s: &App, book: &BookRow, p: &Palette) -> El {
    let id = book.id;
    let titles = col().gap(6.0)
        .child(text(&book.title).font(tracked(face(34.0, 400.0, 40.0), -0.015)).color(p.ink).w_full().wrap().max_lines(2))
        .child(text(&book.author).font(face(15.0, 400.0, 22.0)).color(p.label).w_full().truncate());
    let bar = row().w_full().h(2.0).fill(p.hairline).child(el().w_frac(book.progress.clamp(0.0, 1.0) as f32).min_w(2.0).h(2.0).fill(theme::ribbon()));
    let r = &book.reading;
    let pages = if r.pages == 0 { String::new() } else { [format!("Page {} of {}", r.page, r.pages), time_left(r.minutes_left)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ") };
    let stand = row().gap(16.0).center_y()
        .child(ui::primary("continue", "Continue").on_press(move |s: &mut App| actions::open(s, id)))
        .child(text(&r.label).font(face(13.0, 400.0, 16.0)).color(p.ink).grow(1.0).min_w(0.0).truncate())
        .child(text(pages).font(tabular(face(13.0, 400.0, 16.0))).color(p.label));
    let details = col().grow(1.0).min_w(340.0).max_w(560.0).py(2.0).gap(8.0).justify_between()
        .child(titles)
        .child(text(&r.excerpt).font(face(17.0, 400.0, 27.0)).color(p.ink).w_full().wrap().max_lines(3))
        .child(col().gap(16.0).child(bar).child(stand));
    let picture = carries(with_menu(ticked_cover(s, book, 176.0, 264.0), id), id).label(book.title.clone()).on_press_tx(move |s: &mut App, tx: &mut Tx| press_cover(s, id, tx));
    row().key("continue-reading").w_full().flex_wrap().gaps(20.0, 40.0).child(picture).child(details)
}

fn standing(book: &BookRow) -> String {
    match book.status {
        Status::Finished => "Read".into(),
        _ if book.progress > 0.0 => format!("{:.0}%", book.progress * 100.0),
        _ => String::new(),
    }
}

fn press_cover(s: &mut App, id: i64, tx: &mut Tx) {
    let mods = tx.mods();
    if mods.cmd || mods.shift || !s.selected.is_empty() {
        s.tick(id, mods.shift);
    } else {
        actions::open(s, id);
    }
}

fn with_menu(e: El, id: i64) -> El {
    e.on_secondary_press(move |s: &mut App, press, tx: &mut Tx| actions::book_menu(s, with_ticked(s, id), press, tx))
}

fn ticked_cover(s: &App, book: &BookRow, w: f32, h: f32) -> El {
    let picture = cover(s, book, w, h, true);
    if !s.selected.contains(&book.id) {
        return picture;
    }
    // The ring is inside the cover: the edge of the scrolling page cuts off a ring outside it.
    let ring = Shadow { inset: true, ..theme::ring(3.0, Palette::day().ink) };
    picture.checked(true).child(el().absolute(0.0, 0.0).size(w, h).radius(theme::RADIUS_COVER).box_shadow(ring))
}

fn tile(s: &App, book: &BookRow, p: &Palette) -> El {
    let id = book.id;
    let picture = ticked_cover(s, book, 156.0, 234.0);
    let caption = col().gap(2.0)
        .child(text(&book.title).font(face(13.0, 500.0, 18.0)).color(p.ink).w_full().truncate().a11y_hidden())
        .child(row().gap(8.0).justify_between()
            .child(text(&book.author).font(face(12.0, 400.0, 16.0)).color(p.label).shrink().truncate())
            .child(text(standing(book)).font(tabular(face(12.0, 400.0, 16.0))).color(p.label)));
    let picture = carries(with_menu(ui::pressable(picture), id), id).label(book.title.clone()).focus_ring(2.0, 2.0, p.ink).on_press_tx(move |s: &mut App, tx: &mut Tx| press_cover(s, id, tx));
    with_menu(col().key(format!("book-{id}")).w(156.0).gap(12.0).child(picture).child(caption), id)
}

const DASH: &str = "—";
const TITLE: f32 = 240.0;
const NARROW: f32 = 110.0;
const CUSTOM: f32 = 140.0;
/// The least width of a row without custom columns.
const COLUMNS: f32 = 16.0 + 28.0 + TITLE + 3.0 * NARROW + 84.0 + 112.0 + 64.0;

fn narrows(cell: El) -> El {
    cell.shrink().min_w(NARROW)
}

fn table(s: &App, p: &Palette) -> El {
    let (shown, shown_rev) = s.shown_indices();
    let head = |key: &'static str, name: &str, width: Option<f32>, by: SortBy| {
        let sorted = s.table_sort.filter(|sort| sort.by == by).map(|sort| !sort.down);
        let cell = column_head(key, name, p).sorted(sorted)
            .on_press(move |s: &mut App| s.sort_table(by));
        match width {
            Some(width) => cell.w(width),
            None => cell.grow(1.0).min_w(0.0),
        }
    };
    let all = !shown.is_empty() && s.selected.len() >= shown.len() && shown.iter().all(|&i| s.selected.contains(&s.data.books[i].id));
    let tick_all = ui::focusable(row().key("check-all")).role("checkbox").label("Select all").checked(all).w(28.0).h(30.0).center_y().child(ui::checkbox(all).focus_ring(2.0, 2.0, p.ink)).on_press(move |s: &mut App| s.tick_all(!all));
    let mut header = row().key("header").h(30.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(tick_all)
        .child(head("head-title", "Title", None, SortBy::Title).min_w(TITLE))
        .child(narrows(head("head-author", "Author", Some(170.0), SortBy::Author)))
        .child(narrows(head("head-series", "Series", Some(170.0), SortBy::Series)))
        .child(narrows(head("head-tags", "Tags", Some(160.0), SortBy::Tags)))
        .child(head("head-rating", "Rating", Some(84.0), SortBy::Rating))
        .child(head("head-time", "Time to read", Some(112.0), SortBy::Time))
        .child(head("head-format", "Format", Some(64.0), SortBy::Format));
    for column in &s.data.columns {
        let id = column.id;
        let cell = column_head(format!("head-column-{id}"), &column.name, p).on_press(move |s: &mut App| s.sort_table(SortBy::Column(id)));
        header = header.child(cell.w(CUSTOM));
    }
    let header = header.on_secondary_press(|s: &mut App, press, tx: &mut Tx| actions::column_menu(s, press, tx));
    let rows = col()
        .key("table-rows")
        .role("grid")
        .label("Books")
        .focus_group()
        .w_full()
        .pb(96.0)
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(shown_rev)
        .virtual_rows(
            shown.len(),
            44.0,
            |s: &App, i| {
                let (shown, _) = s.shown_indices();
                let id = shown.get(i).and_then(|&idx| s.data.books.get(idx)).map_or(i as i64, |b| b.id);
                Cow::Owned(format!("row-{id}"))
            },
            |s: &App, i| {
                let (shown, _) = s.shown_indices();
                let Some(&idx) = shown.get(i) else { return el() };
                let book = &s.data.books[idx];
                let id = book.id;
                let on = s.selected.contains(&id);
                let p = Palette::day();
                memo(format!("row-{id}"), (s.data_rev, on, s.data.columns.len()), || table_row(s, book, &p))
            },
        );
    // A window too narrow for the columns scrolls the table sideways.
    let sheet = col().grow(1.0).min_w(COLUMNS + CUSTOM * s.data.columns.len() as f32).h_full()
        .child(header)
        .child(col().key(list_key(s)).w_full().grow(1.0).min_h(0.0).child(rows).scroll(ScrollSpec::default()));
    let mut page = main("table", 24.0)
        .child(toolbar(s, p, "Search, or try author:eliot tag:sea", 360.0, layout_and_add(s)))
        .child(row().key("table-scroll").w_full().grow(1.0).min_h(0.0).scroll_x().child(sheet));
    if !s.selected.is_empty() {
        page = page.child(row().pin(Some(0.0), None, Some(0.0), Some(44.0)).justify_center().child(bulk_bar(s)));
    }
    page
}

fn column_head(key: impl Into<String>, name: &str, p: &Palette) -> El {
    ui::focusable(text(name).key(key).role("columnheader")).font(italic(13.0, 16.0)).color(p.label).focus_ring(2.0, 2.0, p.ink)
}

fn muted(value: &str, size: f32, p: &Palette, ink: bool) -> El {
    if value.is_empty() {
        return text(DASH).font(face(size, 400.0, 16.0)).color(p.leader);
    }
    text(value).font(face(size, 400.0, 16.0)).color(if ink { p.ink } else { p.label }).truncate()
}

fn table_row(s: &App, book: &BookRow, p: &Palette) -> El {
    let id = book.id;
    let on = s.selected.contains(&id);
    let series = match (book.series.as_str(), book.series_index) {
        ("", _) => String::new(),
        (series, n) if n > 0.0 => format!("{series}, {n}"),
        (series, _) => series.to_string(),
    };
    let thumb = cover(s, book, 20.0, 30.0, false);
    let thumb = if book.has_cover { thumb } else { thumb.fill(p.plinth) };
    let rating = if book.rating == 0 { row().w(84.0).child(muted("", 13.0, p, false)) } else { row().w(84.0).center_y().child(ui::stars(book.rating, p.ink)) };
    let time_str = s.index.pace.time_to_read(book).unwrap_or_default();
    let mut line = ui::focusable(row().key(format!("row-{id}")).role("row")).focus_ring(2.0, -2.0, p.ink).h(44.0).px(8.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], p.hairline)
        .child(row().key("check").role("checkbox").label(book.title.clone()).checked(on).w(28.0).h(44.0).center_y().child(ui::checkbox(on)).on_press_tx(move |s: &mut App, tx: &mut Tx| s.tick(id, tx.mods().shift)))
        .child(row().grow(1.0).min_w(TITLE).gap(12.0).pr(12.0).center_y().child(thumb).child(text(&book.title).font(face(13.0, 500.0, 16.0)).color(p.ink).shrink().truncate().a11y_hidden()))
        .child(narrows(row().w(170.0).pr(12.0).child(muted(&book.author, 13.0, p, true).shrink())))
        .child(narrows(row().w(170.0).pr(12.0).child(muted(&series, 13.0, p, true).shrink())))
        .child(narrows(row().w(160.0).pr(12.0).child(muted(&book.tags.join(", "), 12.0, p, false).shrink())))
        .child(rating)
        .child(row().w(112.0).child(muted(&time_str, 12.0, p, false).font(tabular(face(12.0, 400.0, 16.0)))))
        .child(text(&book.format).font(tracked(face(10.0, 400.0, 16.0), 0.06)).text_case(TextCase::Uppercase).color(p.label).w(64.0));
    for column in &s.data.columns {
        let value = muted(book.custom.get(&column.id).map_or("", String::as_str), 12.0, p, false);
        line = line.child(row().w(CUSTOM).child(value.shrink()));
    }
    let line = if on { line.fill(p.plinth) } else { line.hover_fill(theme::rgb(0xFAFAFA)) };
    carries(with_menu(line, id), id).on_press_tx(move |s: &mut App, tx: &mut Tx| {
            let mods = tx.mods();
            if mods.cmd || mods.shift {
                s.tick(id, mods.shift);
            } else {
                tx.live_only();
            }
        })
        .on_double_press(move |s: &mut App| actions::open(s, id))
        .on_key(move |s: &mut App, event: &KeyEvent, tx: &mut Tx| {
            match &event.key {
                Key::Enter => actions::open(s, id),
                Key::Text(t) if t == " " && !tx.key_repeat() => s.tick(id, event.mods.shift),
                _ => return false,
            }
            true
        })
}

fn bulk_bar(s: &App) -> El {
    let count = text(format!("{} selected", s.selected.len())).font(tabular(face(13.0, 400.0, 16.0))).color(rune::oklcha(1.0, 0.0, 0.0, 0.65));
    ui::floating_bar("bulk")
        .child(row().h(28.0).pl(10.0).pr(12.0).center_y().child(count))
        .child(ui::bar_item("bulk-fetch", "Fetch metadata").on_press(|s: &mut App| actions::fetch(s, s.selected.iter().copied().collect())))
        .child(ui::bar_item("bulk-edit", "Edit").on_press(|s: &mut App| actions::edit(s, s.selected.iter().copied().collect())))
        .child(ui::bar_item("bulk-shelf", "Move to shelf").on_press_tx(|s: &mut App, tx: &mut Tx| actions::shelf_menu(s, s.selected.iter().copied().collect(), tx)))
        .child(ui::bar_item("bulk-remove", "Remove…").on_press(|s: &mut App| actions::ask_remove(s, s.selected.iter().copied().collect())))
}

fn highlights(s: &App, p: &Palette) -> El {
    let hv = s.highlights_view();
    let summary = format!("{} and {} in {}", plural(hv.total_highlights, "highlight", "highlights"), plural(hv.total_notes, "note", "notes"), plural(hv.groups.len(), "book", "books"));
    let head = row().h(40.0).pb(20.0).justify_between().center_y()
        .child(text(summary).key("highlight-count").font(tabular(face(13.0, 400.0, 20.0))).color(p.label))
        .child(row().gap(6.0).center_y().child(text("By book").font(face(13.0, 500.0, 20.0)).color(p.ink)).child(ui::chevron(p.ink)));
    let groups = col()
        .key("highlight-groups")
        .w_full()
        .pb(56.0)
        .growth(GrowthSpec::default())
        .virtual_overscan(0.5, 0.25)
        .virtual_rows_version(hv.rev)
        .virtual_rows(
            hv.groups.len(),
            220.0,
            |s: &App, i| {
                let hv = s.highlights_view();
                let id = hv.groups.get(i).and_then(|(b, _)| s.data.books.get(*b)).map_or(i as i64, |b| b.id);
                Cow::Owned(format!("highlights-{id}"))
            },
            |s: &App, i| {
                let hv = s.highlights_view();
                let Some((book_idx, mark_indices)) = hv.groups.get(i) else { return el() };
                let book = &s.data.books[*book_idx];
                let p = Palette::day();
                memo(format!("highlights-{}", book.id), hv.rev, || {
                    let about = row().w(296.0).gap(16.0)
                        .child(cover(s, book, 56.0, 84.0, false))
                        .child(col().max_w(224.0).gap(2.0).pt(2.0)
                            .child(text(&book.title).font(face(15.0, 500.0, 20.0)).color(p.ink).max_w(224.0).truncate())
                            .child(text(&book.author).font(face(13.0, 400.0, 18.0)).color(p.label).max_w(224.0).truncate())
                            .child(text(plural(mark_indices.len(), "highlight", "highlights")).font(tabular(face(12.0, 400.0, 18.0))).color(p.label)));
                    let quotes = col().grow(1.0).min_w(280.0).max_w(600.0).gap(24.0).children(mark_indices.iter().map(|&idx| quote(&s.data.highlights[idx], &p)));
                    row().key(format!("highlights-{}", book.id)).flex_wrap().gaps(20.0, 40.0).py(28.0).border_sides([1.0, 0.0, 0.0, 0.0], p.hairline).border_layout().child(about).child(quotes)
                })
            },
        );
    let export = ui::button("export", "Export…", s).on_press_tx(|s: &mut App, tx: &mut Tx| actions::export_highlights(s, tx));
    let search = ui::search_field("search", &s.highlight_search, "Search highlights and notes", 320.0, |s| &mut s.highlight_search);
    main("highlights", 28.0)
        .child(col().gap(12.0)
            .child(row().key("toolbar").h(32.0).gap(12.0).justify_between().center_y().window_drag().child(search.shrink()).child(row().gap(12.0).center_y().child(export)))
            .children(notice(s)))
        .child(col().grow(1.0).min_h(0.0).child(head).child(col().key(format!("highlight-list-{}", s.highlight_search.text)).px(10.0).mx(-10.0).grow(1.0).min_h(0.0).child(groups).scroll(ScrollSpec::default())))
}

fn quote(h: &Highlight, p: &Palette) -> El {
    let (book, place) = (h.book, h.start);
    let mut parts = vec![h.label.clone()];
    if h.page > 0 {
        parts.push(format!("page {}", h.page));
    }
    parts.push(day(h.created));
    let mut block = ui::focusable(col().key(format!("highlight-{}", h.id)).role("link")).press_on_return().radius(theme::RADIUS_CONTROL).focus_ring(2.0, 6.0, p.ink).gap(8.0)
        .child(text(&h.text).font(face(17.0, 400.0, 27.0)).color(p.ink).w_full().wrap_anywhere());
    if !h.note.is_empty() {
        let note = format!("Note. {}", h.note);
        block = block.child(rich(note, vec![Span::new(0, 6).italic().color(p.label)]).font(face(13.0, 400.0, 19.0)).color(p.ink).w_full().wrap_anywhere());
    }
    let meta = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    block.child(text(meta).font(tabular(face(12.0, 400.0, 16.0))).color(p.label)).on_press(move |s: &mut App| actions::open_at(s, book, place))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn a_dragged_book_goes_to_the_shelf_under_the_pointer() {
        let dir = std::env::temp_dir().join(format!("ribbon-drag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("download.fb2");
        std::fs::write(&source, "<FictionBook><description><title-info><book-title>Heart of Darkness</book-title></title-info></description><body><section><p>The Nellie.</p></section></body></FictionBook>").unwrap();
        let mut app = App::blank(dir.clone());
        app.open_library(&dir.join("Books"));
        let lib = app.lib.as_ref().unwrap();
        let id = lib.add(&source, "", 10).unwrap();
        lib.add_shelf("Sea stories").unwrap();
        app.refresh();
        app.zoom = 1.3;
        let mut rt = Runtime::new(app, crate::views::view, (1440.0, 900.0), Env::new(true, 1.0));
        // The first frame measures the width of the covers, and the second one puts them in rows.
        rt.frame(0.0);
        rt.frame(0.0);
        let mut drag = |to: &str, cancel: bool| {
            let (from, to) = (rt.find(&format!("book-{id}")).unwrap(), rt.find(to).unwrap());
            rt.pointer_move(from.0, from.1);
            rt.pointer_down(from.0, from.1);
            rt.pointer_move(from.0 - 30.0, from.1);
            rt.frame(0.0);
            rt.pointer_move(to.0, to.1);
            rt.frame(0.0);
            assert!(rt.state.carried.is_some());
            if cancel {
                rt.cancel_pointer();
            } else {
                rt.pointer_up(to.0, to.1);
            }
            rt.frame(0.0);
            assert!(rt.state.carried.is_none());
            rt.state.book(id).unwrap().path.clone()
        };
        assert_eq!(drag("search", false), "Heart of Darkness.fb2");
        assert_eq!(drag("shelf-Sea stories", true), "Heart of Darkness.fb2");
        assert_eq!(drag("shelf-Sea stories", false), "Sea stories/Heart of Darkness.fb2");
        assert_eq!(drag("no-shelf", false), "Heart of Darkness.fb2");
    }
}
