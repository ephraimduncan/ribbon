use crate::book::{self, Meta};
use crate::fetch::Fetch;
use crate::hash::FastMap;
use crate::library::db::{BookId, BookRow, Highlight, Place, Status};
use crate::reader::Reader;
use crate::state::{App, EditForm, Naming, Nav, Screen, Sheet, SortBy};
use crate::views;
use rune::{FileDialogOptions, PointerPress, PopupItem, PopupMenu, TextEdit, Tx};

pub fn pick_books(tx: &mut Tx) {
    let options = FileDialogOptions { title: "Add books".into(), ..Default::default() }.filter("Books", &book::EXTENSIONS);
    tx.open_files(options, |s: &mut App, picked, _| {
        match picked {
            Ok(Some(files)) => s.take_in(&files),
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("Could not show the files: {e}. Drop the books on the window instead.")),
        }
    });
}

pub fn show_folder(s: &mut App, tx: &mut Tx) {
    if let Some(lib) = &s.lib
        && let Err(e) = tx.open_path(&lib.root)
    {
        s.notice = Some(e.to_string());
    }
}

pub fn open(s: &mut App, id: BookId) {
    let place = s.book(id).map(|b| b.place).unwrap_or_default();
    open_at(s, id, place);
}

pub fn open_at(s: &mut App, id: BookId, place: Place) {
    if let (Some(lib), Some(row)) = (&s.lib, s.book(id))
        && !lib.path_of(row).exists()
    {
        s.look_again();
    }
    let (Some(lib), Some(row)) = (&s.lib, s.book(id)) else { return };
    match lib.is_there().and_then(|()| book::open(&lib.path_of(row))) {
        Ok(parsed) => {
            s.reader = Some(Reader::new(lib, row.clone(), parsed, place, s.waker.clone()));
            s.screen = Screen::Reader;
            // While books still come in, the reader must count those from before it opened too.
            if s.incoming.is_empty() {
                s.added.clear();
            }
        }
        Err(e) => s.notice = Some(format!("{}: {e}", row.title)),
    }
}

fn rows(s: &App, ids: &[BookId]) -> Vec<BookRow> {
    ids.iter().filter_map(|id| s.book(*id).cloned()).collect()
}

pub fn book_menu(s: &mut App, ids: Vec<BookId>, press: PointerPress, tx: &mut Tx) {
    let one = ids.len() == 1;
    let first = if one { PopupItem::new("open", "Open") } else { PopupItem::new("count", format!("{} books", ids.len())).enabled(false) };
    let mut shelves = PopupMenu::new().item(PopupItem::new("shelf:", "No shelf"));
    for shelf in &s.data.shelves {
        shelves = shelves.item(PopupItem::new(format!("shelf:{shelf}"), shelf.clone()));
    }
    let menu = PopupMenu::new()
        .item(first)
        .separator()
        .item(PopupItem::new("fetch", "Fetch metadata"))
        .item(PopupItem::new("edit", "Edit…"))
        .submenu("Move to shelf", shelves.separator().item(PopupItem::new("new-shelf", "New shelf…")))
        .item(PopupItem::new("reveal", if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" }).enabled(one))
        .item(PopupItem::new("stats", "Statistics…").enabled(one))
        .separator()
        .item(PopupItem::new("want", "Want to read"))
        .item(PopupItem::new("finished", "Finished"))
        .item(PopupItem::new("unread", "Not started"))
        .separator()
        .item(PopupItem::new("remove", "Remove…"));
    tx.popup_menu(menu, press, move |s: &mut App, picked, tx| {
        let Some(picked) = picked else { return };
        match picked.as_ref() {
            "open" => open(s, ids[0]),
            "want" => set_status(s, &ids, Status::Want),
            "finished" => set_status(s, &ids, Status::Finished),
            "unread" => set_status(s, &ids, Status::None),
            "fetch" => fetch(s, ids.clone()),
            "edit" => edit(s, ids.clone()),
            "new-shelf" => name_shelf(s, ids.clone()),
            "stats" => s.sheet = Some(Sheet::Stats(ids[0])),
            "remove" => ask_remove(s, ids.clone()),
            "reveal" => {
                if let (Some(lib), Some(row)) = (&s.lib, s.book(ids[0])) {
                    let _ = tx.reveal_path(lib.path_of(row));
                }
            }
            shelf => {
                if let Some(shelf) = shelf.strip_prefix("shelf:") {
                    shelve(s, &ids, shelf);
                }
            }
        }
    });
}

pub fn shelf_menu(s: &mut App, ids: Vec<BookId>, tx: &mut Tx) {
    let mut menu = PopupMenu::new().item(PopupItem::new("shelf:", "No shelf"));
    for shelf in &s.data.shelves {
        menu = menu.item(PopupItem::new(format!("shelf:{shelf}"), shelf.clone()));
    }
    let menu = menu.separator().item(PopupItem::new("new-shelf", "New shelf…"));
    tx.popup_menu(menu, "bulk-shelf", move |s: &mut App, picked, _| match picked.as_deref() {
        Some("new-shelf") => name_shelf(s, ids.clone()),
        Some(shelf) => shelve(s, &ids, shelf.strip_prefix("shelf:").unwrap_or_default()),
        None => {}
    });
}

pub fn column_menu(s: &mut App, press: PointerPress, tx: &mut Tx) {
    let mut menu = PopupMenu::new().item(PopupItem::new("add", "Add column…"));
    if !s.data.columns.is_empty() {
        menu = menu.separator();
    }
    for column in &s.data.columns {
        menu = menu.item(PopupItem::new(format!("remove:{}", column.id), format!("Remove “{}”", column.name)));
    }
    tx.popup_menu(menu, press, |s: &mut App, picked, _| match picked.as_deref() {
        Some("add") => s.sheet = Some(Sheet::Name(Naming::Column, TextEdit::new(""))),
        Some(remove) => {
            if let Some(id) = remove.strip_prefix("remove:").and_then(|id| id.parse().ok()) {
                remove_column(s, id);
            }
        }
        None => {}
    });
}

fn remove_column(s: &mut App, id: i64) {
    let Some(lib) = &s.lib else { return };
    let result = lib.db.delete_column(id).map_err(|e| e.to_string());
    if result.is_ok() && s.table_sort.is_some_and(|sort| sort.by == SortBy::Column(id)) {
        s.table_sort = None;
    }
    report(s, result);
}

fn report(s: &mut App, result: Result<(), String>) {
    if let Err(e) = result {
        s.notice = Some(e);
    }
    s.refresh();
}

fn set_status(s: &mut App, ids: &[BookId], status: Status) {
    let Some(lib) = &s.lib else { return };
    let result = lib.db.transaction(|db| ids.iter().try_for_each(|id| db.set_status(*id, status))).map_err(|e| e.to_string());
    report(s, result);
}

fn shelve(s: &mut App, ids: &[BookId], shelf: &str) {
    let Some(lib) = &s.lib else { return };
    let result = rows(s, ids).iter().try_for_each(|row| lib.shelve(row, shelf));
    s.selected.clear();
    report(s, result);
}

pub fn name_shelf(s: &mut App, ids: Vec<BookId>) {
    s.sheet = Some(Sheet::Name(Naming::Shelf(ids), TextEdit::new("")));
}

pub fn ask_backup(s: &mut App) {
    s.sheet = Some(Sheet::Name(Naming::Backup, TextEdit::new("ribbon-library")));
}

pub fn ask_restore(s: &mut App, books_only: bool) {
    let name = if books_only { "" } else { "ribbon-library" };
    s.sheet = Some(Sheet::Name(Naming::Restore { books_only }, TextEdit::new(name)));
}

pub fn name_search(s: &mut App) {
    s.sheet = Some(Sheet::Name(Naming::Search, TextEdit::new("")));
}

pub fn confirm_name(s: &mut App) {
    let Some(Sheet::Name(_, edit)) = &s.sheet else { return };
    let name = edit.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    let Some(Sheet::Name(naming, _)) = s.sheet.take() else { return };
    match naming {
        Naming::Backup => return s.keep_backup(Some(name)),
        Naming::Restore { books_only } => return s.restore(name, books_only),
        _ => {}
    }
    let Some(lib) = &s.lib else { return };
    let result = match &naming {
        Naming::Shelf(_) => lib.add_shelf(&name),
        Naming::Search => lib.db.save_search(&name, s.search.text.trim()).map_err(|e| e.to_string()),
        Naming::Column => lib.db.add_column(&name).map(drop).map_err(|e| e.to_string()),
        Naming::Backup | Naming::Restore { .. } => Ok(()),
    };
    report(s, result);
    if let Naming::Shelf(ids) = naming
        && !ids.is_empty()
    {
        shelve(s, &ids, &name);
    }
}

pub fn delete_search(s: &mut App, id: i64) {
    let Some(lib) = &s.lib else { return };
    let result = lib.db.delete_search(id).map_err(|e| e.to_string());
    if s.nav == Nav::Search(id) {
        s.nav = Nav::All;
    }
    report(s, result);
}

pub fn ask_remove(s: &mut App, ids: Vec<BookId>) {
    s.sheet = Some(Sheet::Remove(ids));
}

pub fn remove(s: &mut App) {
    let Some(Sheet::Remove(ids)) = s.sheet.take() else { return };
    let Some(lib) = &s.lib else { return };
    let result = rows(s, &ids).iter().try_for_each(|row| lib.remove(row));
    for id in &ids {
        s.drop_cover(*id);
    }
    report(s, result);
}

pub fn edit(s: &mut App, ids: Vec<BookId>) {
    let books = rows(s, &ids);
    let Some(first) = books.first() else { return };
    let one = books.len() == 1;
    let start = |value: String| TextEdit::new(if one { value } else { String::new() });
    let number = if first.series_index > 0.0 { first.series_index.to_string() } else { String::new() };
    s.sheet = Some(Sheet::Edit(Box::new(EditForm {
        title: start(first.title.clone()),
        author: start(first.author.clone()),
        series: start(first.series.clone()),
        number: start(number),
        tags: start(first.tags.join(", ")),
        rating: one.then_some(first.rating),
        status: one.then_some(first.status),
        columns: s.data.columns.iter().map(|c| (c.id, c.name.clone(), start(first.custom.get(&c.id).cloned().unwrap_or_default()))).collect(),
        ids,
    })));
}

pub fn save_edit(s: &mut App) {
    let Some(Sheet::Edit(form)) = s.sheet.take() else { return };
    let Some(lib) = &s.lib else { return };
    let one = form.ids.len() == 1;
    let typed = |edit: &TextEdit, old: &str| if one || !edit.text.trim().is_empty() { edit.text.trim().to_string() } else { old.to_string() };
    let number = form.number.text.trim();
    let wrong_number = !number.is_empty() && series_index(number).is_none();
    let save = |row: &BookRow| -> rusqlite::Result<()> {
        let tags = typed(&form.tags, &row.tags.join(", "));
        let meta = Meta {
            title: Some(typed(&form.title, &row.title)).filter(|t| !t.is_empty()).unwrap_or_else(|| row.title.clone()),
            author: typed(&form.author, &row.author),
            series: typed(&form.series, &row.series),
            series_index: if one && number.is_empty() { 0.0 } else { series_index(number).unwrap_or(row.series_index) },
            description: row.description.clone(),
            published: row.published.clone(),
            translator: row.translator.clone(),
            language: String::new(),
            tags: split_tags(&tags, &row.tags),
        };
        lib.db.set_meta(row.id, &meta)?;
        if let Some(rating) = form.rating {
            lib.db.set_rating(row.id, rating)?;
        }
        if let Some(status) = form.status {
            lib.db.set_status(row.id, status)?;
        }
        for (column, _, edit) in &form.columns {
            if one || !edit.text.trim().is_empty() {
                lib.db.set_cell(row.id, *column, &edit.text)?;
            }
        }
        Ok(())
    };
    let books = rows(s, &form.ids);
    let result = lib.db.transaction(|_| books.iter().try_for_each(save)).map_err(|e| e.to_string());
    if wrong_number {
        s.notice = Some(format!("“{number}” is not a number, so the number in the series did not change. Type a number such as 2 or 2.5."));
    }
    report(s, result);
}

fn series_index(typed: &str) -> Option<f64> {
    typed.parse().ok().filter(|n: &f64| n.is_finite())
}

/// Splits the text of the Tags field at its commas, but keeps each tag of the book that has a comma in it.
fn split_tags(text: &str, known: &[String]) -> Vec<String> {
    if text == known.join(", ") {
        return known.to_vec();
    }
    let mut tags = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let ends = |tag: &&String| rest.strip_prefix(tag.as_str()).map(str::trim_start).is_some_and(|after| after.is_empty() || after.starts_with(','));
        let end = known.iter().filter(ends).map(String::len).max().or_else(|| rest.find(',')).unwrap_or(rest.len());
        tags.push(rest[..end].trim().to_string());
        rest = rest[end..].trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    }
    tags.retain(|tag| !tag.is_empty());
    tags
}

pub fn find_books(s: &mut App) {
    crate::find::open(s);
}

pub fn fetch(s: &mut App, ids: Vec<BookId>) {
    let books = rows(s, &ids);
    if books.is_empty() {
        return;
    }
    s.fetch = Some(Fetch::start(books, s.waker.clone(), s.demo));
}

pub fn export_highlights(s: &mut App, tx: &mut Tx) {
    let mut by_book: FastMap<BookId, Vec<&Highlight>> = FastMap::default();
    for h in &s.data.highlights {
        by_book.entry(h.book).or_default().push(h);
    }
    let mut out = String::from("# Highlights\n");
    for book in &s.data.books {
        let Some(mine) = by_book.get(&book.id) else { continue };
        out.push_str(&format!("\n## {}\n\n{}\n", book.title, book.author));
        for h in mine {
            out.push_str(&format!("\n> {}\n", h.text.replace('\n', "\n> ")));
            if !h.note.is_empty() {
                out.push_str(&format!("\nNote. {}\n", h.note));
            }
            out.push_str(&format!("\n{}\n", source(h)));
        }
    }
    let options = FileDialogOptions { title: "Export highlights".into(), file_name: Some("Highlights.md".into()), ..Default::default() }.filter("Markdown", &["md"]);
    tx.save_file(options, move |s: &mut App, picked, _| {
        match picked {
            Ok(Some(path)) => {
                if let Err(e) = std::fs::write(&path, &out) {
                    s.notice = Some(format!("Could not write {}: {e}", path.display()));
                }
            }
            Ok(None) => {}
            Err(e) => s.notice = Some(format!("Could not ask where to save the highlights: {e}")),
        }
    });
}

fn source(h: &Highlight) -> String {
    let page = if h.page > 0 { format!("page {}", h.page) } else { String::new() };
    [h.label.clone(), page, views::full_day(h.created)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Sort;

    fn app(name: &str) -> App {
        let home = std::env::temp_dir().join(format!("ribbon-actions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut app = App::blank(home);
        app.demo = true;
        app.create_library();
        let db = &app.lib.as_ref().unwrap().db;
        for (title, tags, series_index) in [("A", vec!["History, Ancient", "sea"], 2.0), ("B", vec!["Rome"], 3.0)] {
            let meta = Meta { title: title.into(), tags: tags.into_iter().map(String::from).collect(), series_index, ..Meta::default() };
            db.add_book(&format!("{title}.fb2"), "fb2", &meta, (1, 1), None, 1).unwrap();
        }
        app.refresh();
        app
    }

    fn change(app: &mut App, ids: &[BookId], fill: impl FnOnce(&mut EditForm)) {
        edit(app, ids.to_vec());
        if let Some(Sheet::Edit(form)) = &mut app.sheet {
            fill(form);
        }
        save_edit(app);
    }

    #[test]
    fn an_edit_keeps_what_the_user_did_not_change() {
        let mut app = app("edit");
        let ids: Vec<BookId> = app.data.books.iter().map(|b| b.id).collect();
        let tags = |app: &App, i: usize| app.data.books[i].tags.join("|");
        let number = |app: &App, i: usize| app.data.books[i].series_index;

        change(&mut app, &ids[..1], |form| form.rating = Some(4));
        assert_eq!((app.data.books[0].rating, tags(&app, 0).as_str(), number(&app, 0)), (4, "History, Ancient|sea", 2.0));
        change(&mut app, &ids, |form| form.author = TextEdit::new("Gibbon"));
        assert_eq!((tags(&app, 0).as_str(), tags(&app, 1).as_str()), ("History, Ancient|sea", "Rome"));
        assert_eq!((number(&app, 0), number(&app, 1)), (2.0, 3.0));

        for wrong in ["#3", "2,5", "inf"] {
            change(&mut app, &ids, |form| form.number = TextEdit::new(wrong));
            assert_eq!((number(&app, 0), number(&app, 1)), (2.0, 3.0));
            assert!(app.notice.take().is_some_and(|n| n.contains(wrong)));
        }
        change(&mut app, &ids[..1], |form| form.number = TextEdit::new(" 2.5 "));
        assert_eq!((number(&app, 0), app.notice.as_ref()), (2.5, None));
        change(&mut app, &ids[..1], |form| form.number = TextEdit::new(""));
        assert_eq!(number(&app, 0), 0.0);
        let _ = std::fs::remove_dir_all(&app.home);
    }

    #[test]
    fn a_known_tag_with_a_comma_stays_whole() {
        let known = ["History, Ancient".to_string(), "sea".to_string()];
        assert_eq!(split_tags("History, Ancient, sea, new", &known), ["History, Ancient", "sea", "new"]);
        assert_eq!(split_tags(" new ,, sea,History, Ancient , old", &known), ["new", "sea", "History, Ancient", "old"]);
        let crossed = ["History", "Ancient, Rome", "History, Ancient"].map(String::from);
        assert_eq!(split_tags(&crossed.join(", "), &crossed), crossed);
        assert_eq!(split_tags("History, Ancient Rome,", &known), ["History", "Ancient Rome"]);
        assert!(split_tags(" , ", &known).is_empty());
    }

    #[test]
    fn a_sheet_without_a_name_stays_open() {
        let mut app = app("name");
        for (typed, open) in [("  ", true), ("Poems", false)] {
            app.sheet = Some(Sheet::Name(Naming::Shelf(Vec::new()), TextEdit::new(typed)));
            confirm_name(&mut app);
            assert_eq!(app.sheet.is_some(), open);
        }
        assert_eq!(app.data.shelves, ["Poems"]);
        let _ = std::fs::remove_dir_all(&app.home);
    }

    #[test]
    fn a_column_that_goes_takes_its_sort_with_it() {
        let mut app = app("column");
        let column = app.lib.as_ref().unwrap().db.add_column("Source").unwrap();
        for (sorted, stays) in [(SortBy::Title, true), (SortBy::Column(column), false)] {
            app.table_sort = Some(Sort { by: sorted, down: false });
            remove_column(&mut app, column);
            assert_eq!(app.table_sort.is_some(), stays);
        }
        let _ = std::fs::remove_dir_all(&app.home);
    }

    #[test]
    fn the_source_of_a_highlight_has_no_empty_parts() {
        let noon = 1_773_489_600;
        let highlight = |label: &str, page: u32| source(&Highlight { label: label.into(), page, created: noon, ..Highlight::default() });
        let day = views::full_day(noon);
        assert!(day.ends_with(" March 2026"));
        assert_eq!(highlight("Chapter 7", 62), format!("Chapter 7, page 62, {day}"));
        assert_eq!(highlight("", 1), format!("page 1, {day}"));
        assert_eq!(highlight("", 0), day);
        assert!(views::day(1_000_000_000).ends_with(" September 2001"));
        assert_eq!(views::day(crate::state::now()).split(' ').count(), 2, "a day of this year needs no year");
    }
}
