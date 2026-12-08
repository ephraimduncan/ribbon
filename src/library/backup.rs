//! A copy of the library that git keeps and GitHub holds: the records as text in
//! `library.json`, each cover as a file, and the book files as they are. The database stays
//! out of the repository, because one page turn changes the whole file.
//!
//! A library cloned onto another machine has its books taken in from their files, and then
//! the records are read back over them.

use super::{DB_NAME, Library};
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::process::Command;

pub const RECORDS: &str = "library.json";
const COVERS: &str = ".ribbon/covers";
/// The tables whose rows belong to a book.
const OF_BOOKS: [&str; 5] = ["tags", "cells", "highlights", "bookmarks", "reading"];
/// The parts of the records that say what the books are. The other parts say what their
/// reader did with them.
const ABOUT_BOOKS: [&str; 4] = ["books", "columns", "tags", "cells"];
/// The same for the fields of one book.
const ABOUT_A_BOOK: [&str; 8] = ["path", "title", "author", "series", "series_index", "description", "published", "translator"];
/// GitHub takes no file larger than 100 MB.
const LARGEST: u64 = 95_000_000;

type Row = Map<String, Value>;

fn fail(e: impl ToString) -> String {
    e.to_string()
}

/// The rows a query gives, each as its columns by name. A picture in a row is left out.
fn rows(lib: &Library, sql: &str) -> Result<Vec<Row>, String> {
    let mut statement = lib.db.conn.prepare(sql).map_err(fail)?;
    let names: Vec<String> = statement.column_names().into_iter().map(String::from).collect();
    let read = statement.query_map([], |row| {
        names.iter().enumerate().map(|(i, name)| {
            let value = match row.get::<_, Sql>(i)? {
                Sql::Integer(n) => json!(n),
                Sql::Real(n) => json!(n),
                Sql::Text(text) => json!(text),
                Sql::Null | Sql::Blob(_) => Value::Null,
            };
            Ok((name.clone(), value))
        }).collect::<rusqlite::Result<Row>>()
    });
    read.map_err(fail)?.collect::<rusqlite::Result<_>>().map_err(fail)
}

fn write_if_changed(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if fs::metadata(file).is_ok_and(|m| m.len() == bytes.len() as u64) && fs::read(file).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    fs::write(file, bytes).map_err(|e| format!("Could not write {}: {e}", file.display()))
}

fn cover_file(book: &str) -> String {
    format!("{}.jpg", book.replace('/', "__"))
}

/// Writes the records and the covers into the library folder. A book is named by its path
/// in the folder and a custom column by its name, because the numbers that the database
/// gives them are different on each machine.
pub fn export(lib: &Library) -> Result<(), String> {
    let mut books = rows(lib, "SELECT * FROM books ORDER BY path")?;
    let field = |row: &Row, name: &str| Some((row.get("id")?.as_i64()?, row.get(name)?.as_str()?.to_string()));
    let paths: HashMap<i64, String> = books.iter().filter_map(|book| field(book, "path")).collect();
    let columns = rows(lib, "SELECT id, name FROM columns ORDER BY id")?;
    let column_names: HashMap<i64, String> = columns.iter().filter_map(|column| field(column, "name")).collect();
    for book in &mut books {
        book.remove("id");
        book.remove("cover");
    }
    let mut records = Row::new();
    records.insert("books".into(), json!(books));
    records.insert("columns".into(), json!(columns.iter().filter_map(|column| column.get("name")).collect::<Vec<_>>()));
    records.insert("searches".into(), json!(rows(lib, "SELECT name, query FROM searches ORDER BY id")?));
    records.insert("settings".into(), json!(rows(lib, "SELECT key, value FROM settings ORDER BY key")?));
    for table in OF_BOOKS {
        let mut list = rows(lib, &format!("SELECT * FROM {table}"))?;
        for row in &mut list {
            row.remove("id");
            for (key, names) in [("book", &paths), ("col", &column_names)] {
                if let Some(name) = row.get(key).and_then(Value::as_i64).and_then(|id| names.get(&id)) {
                    row.insert(key.into(), json!(name));
                }
            }
        }
        // The same order each time, so that git sees only what changed.
        list.sort_by_cached_key(|row| serde_json::to_string(row).unwrap_or_default());
        records.insert(table.into(), json!(list));
    }
    let mut text = serde_json::to_string_pretty(&records).map_err(fail)?;
    text.push('\n');
    write_if_changed(&lib.root.join(RECORDS), text.as_bytes())?;

    let folder = lib.root.join(COVERS);
    fs::create_dir_all(&folder).map_err(fail)?;
    let mut kept = BTreeSet::new();
    let mut stmt = lib.db.conn.prepare_cached("SELECT path, cover FROM books WHERE cover IS NOT NULL").map_err(fail)?;
    let covers = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).map_err(fail)?;
    for row in covers {
        let (path, cover) = row.map_err(fail)?;
        let file = cover_file(&path);
        write_if_changed(&folder.join(&file), &cover)?;
        kept.insert(file);
    }
    for old in fs::read_dir(&folder).into_iter().flatten().flatten().filter(|entry| !kept.contains(&*entry.file_name().to_string_lossy())) {
        let _ = fs::remove_file(old.path());
    }
    Ok(())
}

fn sql(value: &Value) -> Sql {
    match value {
        Value::Bool(yes) => Sql::Integer(i64::from(*yes)),
        Value::Number(n) => n.as_i64().map_or(Sql::Real(n.as_f64().unwrap_or(0.0)), Sql::Integer),
        Value::String(text) => Sql::Text(text.clone()),
        _ => Sql::Null,
    }
}

/// Reads the records back over a library whose books are taken in from their files. A
/// record of a book that has no file is left out.
pub fn import(lib: &Library) -> Result<(), String> {
    let text = fs::read_to_string(lib.root.join(RECORDS)).map_err(fail)?;
    let records: Value = serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))?;
    let conn = &lib.db.conn;
    let list = |name: &str| records[name].as_array().cloned().unwrap_or_default();
    let known = |table: &str| -> rusqlite::Result<BTreeSet<String>> {
        conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?.query_map([], |row| row.get(0))?.collect()
    };
    let write = || -> rusqlite::Result<()> {
        for name in list("columns") {
            conn.execute("INSERT OR IGNORE INTO columns (name) VALUES (?1)", [sql(&name)])?;
        }
        for search in list("searches") {
            conn.execute("INSERT OR REPLACE INTO searches (name, query) VALUES (?1, ?2)", [sql(&search["name"]), sql(&search["query"])])?;
        }
        for setting in list("settings") {
            conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)", [sql(&setting["key"]), sql(&setting["value"])])?;
        }
        let column_ids: HashMap<String, i64> = conn.prepare("SELECT name, id FROM columns")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let fields = known("books")?;
        let mut ids: HashMap<String, i64> = HashMap::new();
        for book in list("books") {
            let Some(path) = book["path"].as_str() else { continue };
            let Ok(id) = conn.prepare_cached("SELECT id FROM books WHERE path = ?1")?.query_row([path], |row| row.get::<_, i64>(0)) else { continue };
            let mut sets = Vec::new();
            let mut values = Vec::new();
            for (field, value) in book.as_object().into_iter().flatten().filter(|(field, _)| *field != "path" && fields.contains(*field)) {
                sets.push(format!("{field} = ?"));
                values.push(sql(value));
            }
            if let Ok(cover) = fs::read(lib.root.join(COVERS).join(cover_file(path))) {
                sets.push("cover = ?".to_string());
                values.push(Sql::Blob(cover));
            }
            if !sets.is_empty() {
                values.push(Sql::Integer(id));
                let query = format!("UPDATE books SET {} WHERE id = ?", sets.join(", "));
                conn.prepare_cached(&query)?.execute(rusqlite::params_from_iter(values))?;
            }
            ids.insert(path.to_string(), id);
        }
        for table in OF_BOOKS {
            let fields = known(table)?;
            // What the files said of a book gives way to what the records say.
            for id in ids.values() {
                conn.execute(&format!("DELETE FROM {table} WHERE book = ?1"), [id])?;
            }
            for row in list(table) {
                let Some(book) = row["book"].as_str().and_then(|path| ids.get(path)) else { continue };
                let mut names = vec!["book".to_string()];
                let mut values = vec![Sql::Integer(*book)];
                for (field, value) in row.as_object().into_iter().flatten().filter(|(field, _)| *field != "book" && fields.contains(*field)) {
                    let value = match field.as_str() {
                        "col" => match value.as_str().and_then(|name| column_ids.get(name)) {
                            Some(id) => Sql::Integer(*id),
                            None => continue,
                        },
                        _ => sql(value),
                    };
                    names.push(field.clone());
                    values.push(value);
                }
                let marks = vec!["?"; names.len()].join(", ");
                conn.execute(&format!("INSERT OR REPLACE INTO {table} ({}) VALUES ({marks})", names.join(", ")), rusqlite::params_from_iter(values))?;
            }
        }
        Ok(())
    };
    conn.execute_batch("BEGIN").map_err(fail)?;
    match write() {
        Ok(()) => conn.execute_batch("COMMIT").map_err(fail),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(format!("Could not read {RECORDS}: {e}"))
        }
    }
}

/// Runs a command in the library folder and gives what it printed, or what it said went wrong.
fn run(root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let done = Command::new(program).args(args).current_dir(root).output().map_err(|e| format!("Could not run {program}: {e}"))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    Err(format!("{program} {}: {}", args[0], said.lines().last().unwrap_or("it failed").trim()))
}

/// Whether the library folder is a repository with somewhere to send its commits.
pub fn is_on(root: &Path) -> bool {
    root.join(".git").exists() && run(root, "git", &["remote", "get-url", "origin"]).is_ok()
}

/// Commits what changed in the folder since the last commit. False when nothing did.
fn commit(lib: &Library) -> Result<bool, String> {
    let root = &lib.root;
    export(lib)?;
    // A book too large for GitHub stays on this machine only.
    let large = lib.files().into_iter().filter(|file| fs::metadata(file).is_ok_and(|about| about.len() > LARGEST)).map(|file| format!("/{}\n", lib.relative(&file)));
    write_if_changed(&root.join(".git/info/exclude"), large.collect::<String>().as_bytes())?;
    run(root, "git", &["add", "-A"])?;
    if run(root, "git", &["status", "--porcelain"])?.trim().is_empty() {
        return Ok(false);
    }
    // A machine where git does not know its user still makes the commit.
    let named = run(root, "git", &["config", "user.email"]).is_ok_and(|email| !email.trim().is_empty());
    let who: &[&str] = if named { &[] } else { &["-c", "user.name=Ribbon", "-c", "user.email=ribbon@localhost"] };
    run(root, "git", &[who, &["commit", "-q", "-m", "Back up the library"]].concat())?;
    Ok(true)
}

/// The file that keeps the time of the last backup. It is inside `.git`, so that the time
/// is not itself a change to back up.
const LAST: &str = ".git/ribbon-backup";

/// When the library last went to GitHub, in seconds since 1970.
pub fn last(root: &Path) -> Option<i64> {
    fs::read_to_string(root.join(LAST)).ok()?.trim().parse().ok()
}

/// Commits what changed and sends it to GitHub.
pub fn save(lib: &Library, now: i64) -> Result<(), String> {
    commit(lib)?;
    // The commits of a run without a network go with this one.
    run(&lib.root, "git", &["push", "-q", "origin", "HEAD"])?;
    write_if_changed(&lib.root.join(LAST), now.to_string().as_bytes())
}

/// Makes the library folder a repository, and makes a private repository of that name on
/// the GitHub account that the `gh` tool is signed in to. Then it sends the library there.
pub fn start(lib: &Library, name: &str, now: i64) -> Result<(), String> {
    let root = &lib.root;
    run(root, "gh", &["auth", "status"]).map_err(|e| if e.starts_with("Could not run") { "Ribbon uses the GitHub tool, gh, for the backup. Install it from cli.github.com.".to_string() } else { "Sign in to GitHub first: run gh auth login in a terminal.".to_string() })?;
    if !root.join(".git").exists() {
        run(root, "git", &["init", "-q", "-b", "main"])?;
    }
    write_if_changed(&root.join(".gitignore"), format!("{DB_NAME}\n{DB_NAME}-journal\n{DB_NAME}-wal\n{DB_NAME}-shm\n.DS_Store\n").as_bytes())?;
    commit(lib)?;
    if is_on(root) {
        return save(lib, now);
    }
    let made = run(root, "gh", &["repo", "create", name, "--private", "--source", ".", "--remote", "origin", "--push"]);
    match made {
        // An earlier try made the repository and did not come to the end. This one goes on from there.
        Err(why) if why.contains("already exists") => {
            let address = run(root, "gh", &["repo", "view", name, "--json", "sshUrl", "--jq", ".sshUrl"])?;
            run(root, "git", &["remote", "add", "origin", address.trim()])?;
            run(root, "git", &["push", "-q", "-u", "origin", "HEAD"]).map_err(|_| format!("GitHub has a repository called {name} with other things in it. Choose another name."))?;
        }
        made => drop(made?),
    }
    write_if_changed(&root.join(LAST), now.to_string().as_bytes())
}

/// Fetches a backup from GitHub into a folder that is not there yet. With `books_only`, the
/// library is for a reader other than the one who made the backup.
pub fn restore(repository: &str, into: &Path, books_only: bool) -> Result<(), String> {
    let parent = into.parent().ok_or("The library needs a folder to go in.")?;
    fs::create_dir_all(parent).map_err(fail)?;
    run(parent, "gh", &["repo", "clone", repository, &into.to_string_lossy()])?;
    if books_only {
        // A folder that kept the marks would open as a full restore on the next try.
        only_books(into).inspect_err(|_| drop(fs::remove_dir_all(into)))?;
    }
    Ok(())
}

/// Takes from a fetched backup all that its reader did with the books: the highlights, the
/// notes, the bookmarks, the places, the ratings and the statistics. The folder also stops
/// being a repository, so that the new library does not go to that reader's GitHub.
fn only_books(root: &Path) -> Result<(), String> {
    fs::remove_dir_all(root.join(".git")).map_err(fail)?;
    let file = root.join(RECORDS);
    // A repository of book files with no records has nothing of a reader in it.
    let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
    let mut records: Row = serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))?;
    records.retain(|part, _| ABOUT_BOOKS.contains(&part.as_str()));
    for book in records.get_mut("books").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(fields) = book.as_object_mut() {
            fields.retain(|field, _| ABOUT_A_BOOK.contains(&field.as_str()));
        }
    }
    fs::write(&file, serde_json::to_string_pretty(&records).map_err(fail)?).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Meta;
    use crate::library::db::{Highlight, Place, Read, Status};

    const BOOK: &str = "<FictionBook><description><title-info><book-title>Heart of Darkness</book-title></title-info></description><body><section><p>The Nellie.</p></section></body></FictionBook>";

    #[test]
    fn a_library_comes_back_from_its_records_and_its_commits() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second, remote) = (scratch.join("first"), scratch.join("second"), scratch.join("remote.git"));
        let lib = Library::open(&first).unwrap();
        fs::create_dir_all(first.join("Sea stories")).unwrap();
        fs::write(first.join("Sea stories/heart.fb2"), BOOK).unwrap();
        lib.sync(10).unwrap();
        let id = lib.db.books().unwrap()[0].id;
        let place = Place { chapter: 0, block: 0, offset: 4 };
        lib.db.add_highlight(&Highlight { book: id, start: place, end: place, text: "Nellie".into(), note: "A yawl.".into(), created: 20, ..Highlight::default() }).unwrap();
        lib.db.add_reading(Read { book: id, day: 739_000, seconds: 600, words: 2_400 }).unwrap();
        lib.db.set_cover(id, b"a cover").unwrap();
        lib.db.set_setting("layout", "table").unwrap();
        let column = lib.db.add_column("Source").unwrap();
        lib.db.set_cell(id, column, "Gutenberg").unwrap();

        // The commits go to a repository on this machine, which stands in for GitHub.
        run(&scratch, "git", &["init", "-q", "--bare", "remote.git"]).unwrap();
        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&first, "git", &["remote", "add", "origin", &remote.to_string_lossy()]).unwrap();
        fs::write(first.join(".gitignore"), format!("{DB_NAME}\n")).unwrap();
        assert_eq!(last(&first), None);
        save(&lib, 40).unwrap();
        assert_eq!(last(&first), Some(40));
        assert!(!commit(&lib).unwrap(), "nothing changed, so there is nothing to commit");

        run(&scratch, "git", &["clone", "-q", &remote.to_string_lossy(), "second"]).unwrap();
        assert!(!second.join(DB_NAME).exists());
        let copy = Library::open(&second).unwrap();
        copy.sync(30).unwrap();
        import(&copy).unwrap();
        let books = copy.db.books().unwrap();
        assert_eq!((books[0].path.as_str(), books[0].added, books[0].has_cover), ("Sea stories/heart.fb2", 10, true));
        assert_eq!(books[0].custom.values().next().map(String::as_str), Some("Gutenberg"));
        let marks = copy.db.highlights(None).unwrap();
        assert_eq!((marks.len(), marks[0].note.as_str(), marks[0].start), (1, "A yawl.", place));
        assert_eq!(copy.db.reading().unwrap()[0].seconds, 600);
        assert_eq!(copy.db.setting("layout").as_deref(), Some("table"));
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn another_reader_gets_the_books_and_not_the_marks() {
        let scratch = std::env::temp_dir().join(format!("ribbon-books-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second) = (scratch.join("first"), scratch.join("second"));
        let lib = Library::open(&first).unwrap();
        fs::write(first.join("heart.fb2"), BOOK).unwrap();
        lib.sync(10).unwrap();
        let id = lib.db.books().unwrap()[0].id;
        lib.db.set_meta(id, &Meta { title: "Heart of Darkness (1899)".into(), tags: vec!["sea".into()], ..Meta::default() }).unwrap();
        lib.db.set_cover(id, b"a cover").unwrap();
        lib.db.set_status(id, Status::Finished).unwrap();
        lib.db.set_rating(id, 4).unwrap();
        let place = Place { chapter: 0, block: 0, offset: 4 };
        lib.db.add_highlight(&Highlight { book: id, start: place, end: place, text: "Nellie".into(), note: "A yawl.".into(), created: 20, ..Highlight::default() }).unwrap();
        lib.db.add_reading(Read { book: id, day: 739_000, seconds: 600, words: 2_400 }).unwrap();
        lib.db.set_setting("layout", "table").unwrap();

        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        fs::write(first.join(".gitignore"), format!("{DB_NAME}*\n")).unwrap();
        commit(&lib).unwrap();
        run(&scratch, "git", &["clone", "-q", "first", "second"]).unwrap();
        only_books(&second).unwrap();

        assert!(!second.join(".git").exists(), "the copy must not go to the first reader's GitHub");
        let copy = Library::open(&second).unwrap();
        copy.sync(30).unwrap();
        import(&copy).unwrap();
        let books = copy.db.books().unwrap();
        assert_eq!((books[0].title.as_str(), books[0].tags.as_slice(), books[0].has_cover), ("Heart of Darkness (1899)", ["sea".to_string()].as_slice(), true));
        assert_eq!((books[0].status, books[0].rating, books[0].added), (Status::None, 0, 30));
        assert!(copy.db.highlights(None).unwrap().is_empty());
        assert!(copy.db.reading().unwrap().is_empty());
        assert_eq!(copy.db.setting("layout"), None);
        let _ = fs::remove_dir_all(&scratch);
    }
}
