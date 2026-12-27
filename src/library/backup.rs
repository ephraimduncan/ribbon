use super::{DB_NAME, Library, SHELF_ORDER, clean};
use crate::book::{Meta, format_of};
use crate::hash::{FastMap, FastSet};
use icu_normalizer::ComposingNormalizerBorrowed;
use rusqlite::types::{ToSqlOutput, Value as Sql, ValueRef};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::env;
use std::fmt;
use std::fs;
use std::hash::Hash;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub const RECORDS: &str = "library.json";
const MESSAGE: &str = "Back up the library";
const COVERS: &str = ".ribbon/covers";
const ABOUT_BOOKS: [&str; 5] = ["books", "columns", "tags", "cells", "shelves"];
const ABOUT_A_BOOK: [&str; 8] = ["path", "title", "author", "series", "series_index", "description", "published", "translator"];
/// GitHub takes no file larger than 100 MB.
const GITHUB_LIMIT: u64 = 100 << 20;
const LARGEST: u64 = 95_000_000;
const LARGE_START: &str = "# Ribbon: files that are too large for GitHub\n";
const LARGE_END: &str = "# Ribbon: end\n";
/// Most disks take no file name longer than 255 bytes.
const LONGEST_NAME: usize = 255;
const SIGN_IN: &str = "Sign in to GitHub first: run gh auth login in a terminal.";
const NEW_HOST: &str = "This computer has not connected to GitHub with SSH before. Run ssh -T git@github.com in a terminal, compare the key that it shows with the keys on GitHub’s website, and type yes. Then try again.";
/// A slow connection must have the time to send the first backup.
const LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
const DB_FILES: [&str; 4] = [DB_NAME, "library.db-journal", "library.db-wal", "library.db-shm"];

fn fail(e: impl ToString) -> String {
    e.to_string()
}

struct Table {
    cols: Vec<String>,
    vals: Vec<Sql>,
    order: Vec<usize>,
    book_col: Option<usize>,
    col_col: Option<usize>,
}

impl Table {
    #[inline]
    fn row(&self, idx: usize) -> &[Sql] {
        let ncols = self.cols.len();
        &self.vals[idx * ncols..(idx + 1) * ncols]
    }

    fn sort_by_resolved(&mut self, paths: &FastMap<i64, String>, column_names: &FastMap<i64, String>) {
        let ncols = self.cols.len();
        let vals = &self.vals;
        let (book_col, col_col) = (self.book_col, self.col_col);
        self.order.sort_unstable_by(|&ai, &bi| {
            let a = &vals[ai * ncols..(ai + 1) * ncols];
            let b = &vals[bi * ncols..(bi + 1) * ncols];
            for (ci, (av, bv)) in a.iter().zip(b.iter()).enumerate() {
                let resolve = if Some(ci) == book_col {
                    Some(paths)
                } else if Some(ci) == col_col {
                    Some(column_names)
                } else {
                    None
                };
                let ord = cmp_sql_cell(av, bv, resolve);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        });
    }

    fn write_json(&self, out: &mut Vec<u8>, key: &str, paths: &FastMap<i64, String>, column_names: &FastMap<i64, String>, comma_after: bool) {
        out.extend_from_slice(b"  \"");
        out.extend_from_slice(key.as_bytes());
        out.extend_from_slice(b"\": [");
        if !self.order.is_empty() {
            out.push(b'\n');
            for (ri, &row_idx) in self.order.iter().enumerate() {
                let row = self.row(row_idx);
                if ri > 0 {
                    out.extend_from_slice(b",\n");
                }
                out.extend_from_slice(b"    {\n");
                for (ci, (name, val)) in self.cols.iter().zip(row.iter()).enumerate() {
                    if ci > 0 {
                        out.extend_from_slice(b",\n");
                    }
                    out.extend_from_slice(b"      ");
                    write_json_str(out, name);
                    out.extend_from_slice(b": ");
                    if Some(ci) == self.book_col
                        && let Sql::Integer(id) = val
                        && let Some(path) = paths.get(id)
                    {
                        write_json_str(out, path);
                    } else if Some(ci) == self.col_col
                        && let Sql::Integer(id) = val
                        && let Some(cname) = column_names.get(id)
                    {
                        write_json_str(out, cname);
                    } else {
                        write_sql_value(out, val);
                    }
                }
                out.extend_from_slice(b"\n    }");
            }
            out.extend_from_slice(b"\n  ]");
        } else {
            out.push(b']');
        }
        if comma_after {
            out.push(b',');
        }
        out.push(b'\n');
    }
}

fn read_table(lib: &Library, sql: &str, drop_cols: &[&str], resolve_refs: bool) -> Result<Table, String> {
    let mut statement = lib.db.conn.prepare_cached(sql).map_err(fail)?;
    let mut kept: Vec<(String, usize)> = statement
        .column_names()
        .into_iter()
        .enumerate()
        .filter(|(_, name)| !drop_cols.contains(name))
        .map(|(i, name)| (name.to_string(), i))
        .collect();
    kept.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let idxs: Vec<usize> = kept.iter().map(|(_, i)| *i).collect();
    let cols: Vec<String> = kept.into_iter().map(|(n, _)| n).collect();
    let book_col = resolve_refs.then(|| cols.iter().position(|c| c == "book")).flatten();
    let col_col = resolve_refs.then(|| cols.iter().position(|c| c == "col")).flatten();
    let mut vals = Vec::new();
    let mut count = 0usize;
    let mut rows = statement.query([]).map_err(fail)?;
    while let Some(row) = rows.next().map_err(fail)? {
        for &i in &idxs {
            let v = match row.get::<_, Sql>(i).map_err(fail)? {
                Sql::Blob(_) => Sql::Null,
                other => other,
            };
            vals.push(v);
        }
        count += 1;
    }
    let order = (0..count).collect();
    Ok(Table { cols, vals, order, book_col, col_col })
}

fn write_json_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    if bytes.iter().all(|&b| b >= 0x20 && b != b'"' && b != b'\\') {
        out.push(b'"');
        out.extend_from_slice(bytes);
        out.push(b'"');
    } else {
        let _ = serde_json::to_writer(out, s);
    }
}

fn write_names(out: &mut Vec<u8>, key: &str, names: &[String]) {
    out.extend_from_slice(b"  \"");
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(b"\": [");
    if !names.is_empty() {
        out.push(b'\n');
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(b",\n");
            }
            out.extend_from_slice(b"    ");
            write_json_str(out, name);
        }
        out.extend_from_slice(b"\n  ");
    }
    out.extend_from_slice(b"],\n");
}

fn write_i64(out: &mut Vec<u8>, n: i64) {
    let mut buf = [0u8; 24];
    let mut v = n.unsigned_abs();
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if n < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    out.extend_from_slice(&buf[i..]);
}

fn write_sql_value(out: &mut Vec<u8>, val: &Sql) {
    match val {
        Sql::Null | Sql::Blob(_) => out.extend_from_slice(b"null"),
        Sql::Integer(n) => write_i64(out, *n),
        Sql::Real(f) => {
            if *f == 0.0 {
                out.extend_from_slice(if f.is_sign_negative() { b"-0.0" } else { b"0.0" });
            } else if f.is_finite() {
                let _ = serde_json::to_writer(out, f);
            } else {
                out.extend_from_slice(b"null");
            }
        }
        Sql::Text(s) => write_json_str(out, s),
    }
}

fn cmp_sql_cell(a: &Sql, b: &Sql, resolve: Option<&FastMap<i64, String>>) -> Ordering {
    enum Key<'a> {
        Null,
        Int(i64),
        Real(f64),
        Text(&'a str),
    }
    fn key_of<'a>(v: &'a Sql, resolve: Option<&'a FastMap<i64, String>>) -> Key<'a> {
        match v {
            Sql::Null | Sql::Blob(_) => Key::Null,
            Sql::Integer(n) => match resolve.and_then(|m| m.get(n)) {
                Some(s) => Key::Text(s.as_str()),
                None => Key::Int(*n),
            },
            Sql::Real(f) => Key::Real(*f),
            Sql::Text(s) => Key::Text(s.as_str()),
        }
    }
    match (key_of(a, resolve), key_of(b, resolve)) {
        (Key::Null, Key::Null) => Ordering::Equal,
        (Key::Null, _) => Ordering::Less,
        (_, Key::Null) => Ordering::Greater,
        (Key::Int(x), Key::Int(y)) => x.cmp(&y),
        (Key::Int(_), _) => Ordering::Less,
        (_, Key::Int(_)) => Ordering::Greater,
        (Key::Real(x), Key::Real(y)) => x.total_cmp(&y),
        (Key::Real(_), _) => Ordering::Less,
        (_, Key::Real(_)) => Ordering::Greater,
        (Key::Text(x), Key::Text(y)) => x.cmp(y),
    }
}

fn write_if_changed(file: &Path, bytes: &[u8]) -> Result<(), String> {
    if fs::metadata(file).is_ok_and(|m| m.len() == bytes.len() as u64) && fs::read(file).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    fs::write(file, bytes).map_err(|e| format!("Could not write {}: {e}", file.display()))
}

fn cover_file(book: &str) -> String {
    let name = full_cover_file(book);
    if name.len() <= LONGEST_NAME {
        return name;
    }
    // Later versions and other machines must find the same name, so the hash is written out here.
    let hash = book.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    format!("{}-{hash:016x}.jpg", &name[..name.floor_char_boundary(200)])
}

fn full_cover_file(book: &str) -> String {
    format!("{}.jpg", book.replace('%', "%25").replace('/', "%2F"))
}

fn legacy_cover_file(book: &str) -> String {
    format!("{}.jpg", book.replace('/', "__"))
}

/// Each name that a version of Ribbon gave to the cover of a book, the present one first.
fn cover_files(book: &str) -> [String; 3] {
    [cover_file(book), full_cover_file(book), legacy_cover_file(book)]
}

/// Git on macOS compares the composed form of each path, and other systems compare the path on the disk.
fn exclude(path: &str) -> String {
    let composed = ComposingNormalizerBorrowed::new_nfc().normalize(path);
    if composed == path { escape_exclude(path) } else { escape_exclude(path) + &escape_exclude(&composed) }
}

fn escape_exclude(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('/');
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']' | '#' | '!') {
            out.push('\\');
        }
        out.push(if c == '\n' { '?' } else { c });
    }
    out.push('\n');
    out
}

pub fn export(lib: &Library) -> Result<(), String> {
    // The app can write while the backup reads, so each read is of the same moment.
    let _moment = lib.db.conn.unchecked_transaction().map_err(fail)?;
    let mut paths: FastMap<i64, String> = FastMap::default();
    {
        let mut stmt = lib.db.conn.prepare_cached("SELECT id, path FROM books").map_err(fail)?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(fail)? {
            let (id, path) = row.map_err(fail)?;
            paths.insert(id, path);
        }
    }
    let mut column_names: FastMap<i64, String> = FastMap::default();
    let mut ordered_columns: Vec<String> = Vec::new();
    {
        let mut stmt = lib.db.conn.prepare_cached("SELECT id, name FROM columns ORDER BY id").map_err(fail)?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(fail)? {
            let (id, name) = row.map_err(fail)?;
            column_names.insert(id, name.clone());
            ordered_columns.push(name);
        }
    }

    let books = read_table(lib, "SELECT * FROM books ORDER BY path", &["id", "cover"], false)?;
    let searches = read_table(lib, "SELECT name, query FROM searches ORDER BY id", &[], false)?;
    let settings = read_table(lib, &format!("SELECT key, value FROM settings WHERE key <> '{SHELF_ORDER}' ORDER BY key"), &[], false)?;

    let read_child = |table: &str| -> Result<Table, String> {
        let mut t = read_table(lib, &format!("SELECT * FROM {table}"), &["id"], true)?;
        t.sort_by_resolved(&paths, &column_names);
        Ok(t)
    };

    let bookmarks = read_child("bookmarks")?;
    let cells = read_child("cells")?;
    let highlights = read_child("highlights")?;
    let reading = read_child("reading")?;
    let tags = read_table(lib, "SELECT tags.* FROM tags JOIN books ON books.id = tags.book ORDER BY books.path, tags.rowid", &[], true)?;

    let mut out = Vec::with_capacity(64 * 1024);
    out.extend_from_slice(b"{\n");
    bookmarks.write_json(&mut out, "bookmarks", &paths, &column_names, true);
    books.write_json(&mut out, "books", &paths, &column_names, true);
    cells.write_json(&mut out, "cells", &paths, &column_names, true);
    write_names(&mut out, "columns", &ordered_columns);
    highlights.write_json(&mut out, "highlights", &paths, &column_names, true);
    reading.write_json(&mut out, "reading", &paths, &column_names, true);
    searches.write_json(&mut out, "searches", &paths, &column_names, true);
    settings.write_json(&mut out, "settings", &paths, &column_names, true);
    write_names(&mut out, "shelves", &lib.shelves());
    tags.write_json(&mut out, "tags", &paths, &column_names, false);
    out.extend_from_slice(b"}\n");
    write_if_changed(&lib.root.join(RECORDS), &out)?;

    let folder = lib.root.join(COVERS);
    fs::create_dir_all(&folder).map_err(fail)?;
    let mut stmt = lib.db.conn.prepare_cached("SELECT path FROM books WHERE cover IS NOT NULL").map_err(fail)?;
    let kept: FastSet<String> = stmt.query_map([], |r| Ok(cover_file(&r.get::<_, String>(0)?))).map_err(fail)?.collect::<rusqlite::Result<_>>().map_err(fail)?;
    // Names that differ only in letter case are one file on most disks, so the old names go first.
    for old in fs::read_dir(&folder).into_iter().flatten().flatten().filter(|entry| !kept.contains(&*entry.file_name().to_string_lossy())) {
        let _ = fs::remove_file(old.path());
    }
    let mut stmt = lib.db.conn.prepare_cached("SELECT path, cover FROM books WHERE cover IS NOT NULL").map_err(fail)?;
    let covers = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).map_err(fail)?;
    for row in covers {
        let (path, cover) = row.map_err(fail)?;
        write_if_changed(&folder.join(cover_file(&path)), &cover)?;
    }
    Ok(())
}

fn intern_col(name: &str) -> Cow<'static, str> {
    match name {
        "id" => Cow::Borrowed("id"),
        "path" => Cow::Borrowed("path"),
        "title" => Cow::Borrowed("title"),
        "author" => Cow::Borrowed("author"),
        "series" => Cow::Borrowed("series"),
        "series_index" => Cow::Borrowed("series_index"),
        "rating" => Cow::Borrowed("rating"),
        "format" => Cow::Borrowed("format"),
        "description" => Cow::Borrowed("description"),
        "published" => Cow::Borrowed("published"),
        "translator" => Cow::Borrowed("translator"),
        "added" => Cow::Borrowed("added"),
        "opened" => Cow::Borrowed("opened"),
        "status" => Cow::Borrowed("status"),
        "progress" => Cow::Borrowed("progress"),
        "chapter" => Cow::Borrowed("chapter"),
        "block" => Cow::Borrowed("block"),
        "offset" => Cow::Borrowed("offset"),
        "label" => Cow::Borrowed("label"),
        "excerpt" => Cow::Borrowed("excerpt"),
        "page" => Cow::Borrowed("page"),
        "pages" => Cow::Borrowed("pages"),
        "minutes_left" => Cow::Borrowed("minutes_left"),
        "size" => Cow::Borrowed("size"),
        "cover" => Cow::Borrowed("cover"),
        "words" => Cow::Borrowed("words"),
        "book" => Cow::Borrowed("book"),
        "tag" => Cow::Borrowed("tag"),
        "col" => Cow::Borrowed("col"),
        "value" => Cow::Borrowed("value"),
        "start_block" => Cow::Borrowed("start_block"),
        "start_offset" => Cow::Borrowed("start_offset"),
        "end_block" => Cow::Borrowed("end_block"),
        "end_offset" => Cow::Borrowed("end_offset"),
        "text" => Cow::Borrowed("text"),
        "note" => Cow::Borrowed("note"),
        "created" => Cow::Borrowed("created"),
        "tint" => Cow::Borrowed("tint"),
        "stroke" => Cow::Borrowed("stroke"),
        "day" => Cow::Borrowed("day"),
        "seconds" => Cow::Borrowed("seconds"),
        "name" => Cow::Borrowed("name"),
        "query" => Cow::Borrowed("query"),
        "key" => Cow::Borrowed("key"),
        other => Cow::Owned(other.to_string()),
    }
}

struct JsonSql(Sql);

impl<'de> Deserialize<'de> for JsonSql {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = JsonSql;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON scalar")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Integer(i64::from(v))))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Integer(v)))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(JsonSql(if let Ok(n) = i64::try_from(v) { Sql::Integer(n) } else { Sql::Real(v as f64) }))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Real(v)))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Text(v.to_string())))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Text(v)))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Null))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(JsonSql(Sql::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(JsonSql(Sql::Null))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(JsonSql(Sql::Null))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct ImportRow(Vec<(Cow<'static, str>, Sql)>);

impl ImportRow {
    fn get(&self, key: &str) -> Option<&Sql> {
        self.0.iter().find(|(k, _)| k.as_ref() == key).map(|(_, v)| v)
    }

    fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Sql::Text(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    fn get_ref(&self, key: &str) -> ToSqlOutput<'_> {
        self.get(key).map_or(ToSqlOutput::Borrowed(ValueRef::Null), sql_ref)
    }
}

impl<'de> Deserialize<'de> for ImportRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ImportRow;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a record object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::with_capacity(map.size_hint().unwrap_or(8));
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    let val: JsonSql = map.next_value()?;
                    fields.push((intern_col(&key), val.0));
                }
                Ok(ImportRow(fields))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(ImportRow(Vec::new()))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct ImportRecords {
    columns: Vec<JsonSql>,
    searches: Vec<ImportRow>,
    settings: Vec<ImportRow>,
    shelves: Vec<JsonSql>,
    books: Vec<ImportRow>,
    tags: Vec<ImportRow>,
    cells: Vec<ImportRow>,
    highlights: Vec<ImportRow>,
    bookmarks: Vec<ImportRow>,
    reading: Vec<ImportRow>,
}

impl<'de> Deserialize<'de> for ImportRecords {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ImportRecords;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a library backup object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut rec = ImportRecords::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "columns" => rec.columns = map.next_value::<Option<Vec<JsonSql>>>()?.unwrap_or_default(),
                        "searches" => rec.searches = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "settings" => rec.settings = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "shelves" => rec.shelves = map.next_value::<Option<Vec<JsonSql>>>()?.unwrap_or_default(),
                        "books" => rec.books = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "tags" => rec.tags = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "cells" => rec.cells = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "highlights" => rec.highlights = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "bookmarks" => rec.bookmarks = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        "reading" => rec.reading = map.next_value::<Option<Vec<ImportRow>>>()?.unwrap_or_default(),
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(rec)
            }
        }
        deserializer.deserialize_map(V)
    }
}

#[inline]
fn sql_ref(v: &Sql) -> ToSqlOutput<'_> {
    ToSqlOutput::Borrowed(match v {
        Sql::Null => ValueRef::Null,
        Sql::Integer(n) => ValueRef::Integer(*n),
        Sql::Real(f) => ValueRef::Real(*f),
        Sql::Text(s) => ValueRef::Text(s.as_bytes()),
        Sql::Blob(b) => ValueRef::Blob(b.as_slice()),
    })
}

/// The setting that stays while the records of a backup are not in the library yet. An import that stops
/// half way then runs again at the next start, and no backup goes over the records before that.
const WAITING: &str = "records-waiting";

pub fn awaits_records(lib: &Library) -> Result<bool, String> {
    if !lib.root.join(RECORDS).exists() {
        lib.db.conn.execute("DELETE FROM settings WHERE key = ?1", [WAITING]).map_err(fail)?;
        return Ok(false);
    }
    let new: bool = lib.db.conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM books) AND NOT EXISTS (SELECT 1 FROM settings)", [], |r| r.get(0)).map_err(fail)?;
    if new {
        lib.db.set_setting(WAITING, "1").map_err(fail)?;
    }
    Ok(lib.db.setting(WAITING).is_some())
}

/// macOS and git can change the letter case or the Unicode form of a path.
pub(super) fn fold(path: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc().normalize(&path.to_lowercase()).into_owned()
}

/// Finds each path of a backup in the library. A path with no equal goes to the only one that differs in its spelling.
fn pair<'a, T: Copy + Eq + Hash>(paths: impl Iterator<Item = &'a str>, there: &FastMap<&str, T>) -> FastMap<&'a str, T> {
    let mut found = FastMap::default();
    let mut rest: FastMap<String, (BTreeSet<&str>, Vec<T>)> = FastMap::default();
    for path in paths {
        if let Some(&item) = there.get(path) {
            found.insert(path, item);
        } else {
            rest.entry(fold(path)).or_default().0.insert(path);
        }
    }
    if rest.is_empty() {
        return found;
    }
    for (path, &item) in there {
        if let Some((_, items)) = rest.get_mut(&fold(path)) {
            items.push(item);
        }
    }
    let taken: FastSet<T> = found.values().copied().collect();
    for (paths, items) in rest.into_values() {
        if let ([item], 1) = (&items[..], paths.len())
            && !taken.contains(item)
        {
            found.extend(paths.into_iter().map(|path| (path, *item)));
        }
    }
    found
}

/// Takes the records in before the first look at the files, so that Ribbon reads only the books that changed after the backup.
/// Gives false if that is not possible: the library has books, or the records do not tell all about each book.
pub fn import_first(lib: &Library) -> bool {
    let complete = |book: &ImportRow| book.get_str("path").is_some_and(|path| waits(book, path)) && ABOUT_A_BOOK.iter().chain(&["format", "size"]).all(|field| book.get(field).is_some());
    let new = lib.db.book_paths().is_ok_and(|books| books.is_empty());
    new && read_records(lib).is_ok_and(|records| records.books.iter().all(complete) && write_records(lib, &records).is_ok())
}

/// Puts the records of a backup on the books of the library. A book with no file keeps its records and waits for the file.
/// Returns the paths of the books with no file.
pub fn import(lib: &Library) -> Result<Vec<String>, String> {
    write_records(lib, &read_records(lib)?)
}

fn read_records(lib: &Library) -> Result<ImportRecords, String> {
    let text = fs::read_to_string(lib.root.join(RECORDS)).map_err(fail)?;
    serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))
}

fn write_records(lib: &Library, records: &ImportRecords) -> Result<Vec<String>, String> {
    let conn = &lib.db.conn;
    let known = |table: &str| -> rusqlite::Result<BTreeSet<String>> {
        conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?.query_map([], |row| row.get(0))?.collect()
    };
    let paths = || records.books.iter().filter_map(|book| book.get_str("path"));
    let books = lib.db.book_paths().map_err(fail)?;
    let mut ids = pair(paths(), &books.iter().map(|(id, path)| (path.as_str(), *id)).collect());
    let folder = lib.root.join(COVERS);
    let files: Vec<String> = fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let names: Vec<String> = paths().flat_map(cover_files).collect();
    let covers = pair(names.iter().map(String::as_str), &files.iter().map(|file| (file.as_str(), file)).collect());
    let mut missing = Vec::new();
    let mut write = || -> rusqlite::Result<()> {
        {
            let mut stmt = conn.prepare_cached("INSERT OR IGNORE INTO columns (name) VALUES (?1)")?;
            for name in &records.columns {
                stmt.execute([sql_ref(&name.0)])?;
            }
        }
        {
            let mut stmt = conn.prepare_cached("INSERT OR REPLACE INTO searches (name, query) VALUES (?1, ?2)")?;
            for search in &records.searches {
                stmt.execute([search.get_ref("name"), search.get_ref("query")])?;
            }
        }
        {
            let mut stmt = conn.prepare_cached("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)")?;
            // The library finds out for itself which covers and words are still necessary.
            for setting in records.settings.iter().filter(|setting| !matches!(setting.get_str("key"), Some("cover-rules" | "words-counted"))) {
                stmt.execute([setting.get_ref("key"), setting.get_ref("value")])?;
            }
        }
        let column_ids: FastMap<String, i64> = conn
            .prepare_cached("SELECT name, id FROM columns")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let fields = known("books")?;
        let mut key_buf: Vec<&str> = Vec::with_capacity(32);
        let mut last_book_keys: Vec<String> = Vec::new();
        let mut last_book_cover = false;
        let mut last_book_sql = String::new();
        let mut book_stmt: Option<rusqlite::Statement<'_>> = None;
        let mut val_buf: Vec<ToSqlOutput<'_>> = Vec::with_capacity(32);
        for book in &records.books {
            let Some(path) = book.get_str("path") else { continue };
            let id = match ids.get(path) {
                Some(&id) => id,
                None if waits(book, path) => {
                    let id = lib.db.add_book(path, book.get_str("format").unwrap_or_default(), &Meta::default(), (0, 0), None, 0)?;
                    if !lib.path_from_rel(path).exists() {
                        missing.push(path.to_string());
                    }
                    ids.insert(path, id);
                    id
                }
                None => continue,
            };
            key_buf.clear();
            val_buf.clear();
            for (field, value) in &book.0 {
                let fname = field.as_ref();
                if !matches!(fname, "id" | "path" | "cover") && fields.contains(fname) {
                    key_buf.push(fname);
                    val_buf.push(sql_ref(value));
                }
            }
            let cover_bytes = cover_files(path).iter().find_map(|name| fs::read(folder.join(covers.get(name.as_str())?)).ok());
            let has_cover = cover_bytes.is_some();
            if let Some(bytes) = cover_bytes {
                val_buf.push(ToSqlOutput::Owned(Sql::Blob(bytes)));
            }
            if !key_buf.is_empty() || has_cover {
                val_buf.push(ToSqlOutput::Borrowed(ValueRef::Integer(id)));
                let same_layout = book_stmt.is_some()
                    && last_book_cover == has_cover
                    && last_book_keys.len() == key_buf.len()
                    && last_book_keys.iter().zip(key_buf.iter()).all(|(a, b)| a == b);
                if !same_layout {
                    last_book_keys.clear();
                    last_book_keys.extend(key_buf.iter().map(|s| (*s).to_string()));
                    last_book_cover = has_cover;
                    last_book_sql.clear();
                    last_book_sql.push_str("UPDATE books SET ");
                    for (i, k) in key_buf.iter().enumerate() {
                        if i > 0 {
                            last_book_sql.push_str(", ");
                        }
                        last_book_sql.push_str(k);
                        last_book_sql.push_str(" = ?");
                    }
                    if has_cover {
                        if !key_buf.is_empty() {
                            last_book_sql.push_str(", ");
                        }
                        last_book_sql.push_str("cover = ?");
                    }
                    last_book_sql.push_str(" WHERE id = ?");
                    book_stmt = Some(conn.prepare(&last_book_sql)?);
                }
                if let Some(stmt) = &mut book_stmt {
                    stmt.execute(rusqlite::params_from_iter(val_buf.drain(..)))?;
                }
            }
        }
        drop(book_stmt);
        let child_tables: [(&str, &[ImportRow]); 5] = [
            ("tags", &records.tags),
            ("cells", &records.cells),
            ("highlights", &records.highlights),
            ("bookmarks", &records.bookmarks),
            ("reading", &records.reading),
        ];
        let mut last_keys: Vec<String> = Vec::new();
        let mut last_sql = String::new();
        for (table, list) in child_tables {
            let fields = known(table)?;
            // Only tags come from the book files. Rows of the other tables are what the user added while the records waited.
            if table == "tags" {
                let mut del = conn.prepare("DELETE FROM tags WHERE book = ?1")?;
                for &id in ids.values() {
                    del.execute([id])?;
                }
            }
            last_keys.clear();
            last_sql.clear();
            let mut row_stmt: Option<rusqlite::Statement<'_>> = None;
            'rows: for row in list {
                let Some(&book) = row.get_str("book").and_then(|path| ids.get(path)) else { continue };
                key_buf.clear();
                val_buf.clear();
                key_buf.push("book");
                val_buf.push(ToSqlOutput::Borrowed(ValueRef::Integer(book)));
                for (field, value) in &row.0 {
                    let fname = field.as_ref();
                    if matches!(fname, "id" | "book") || !fields.contains(fname) {
                        continue;
                    }
                    let bound = if fname == "col" {
                        let Some(col_id) = (match value {
                            Sql::Text(name) => column_ids.get(name.as_str()),
                            _ => None,
                        }) else {
                            continue 'rows;
                        };
                        ToSqlOutput::Borrowed(ValueRef::Integer(*col_id))
                    } else {
                        sql_ref(value)
                    };
                    key_buf.push(fname);
                    val_buf.push(bound);
                }
                let same_layout = row_stmt.is_some()
                    && last_keys.len() == key_buf.len()
                    && last_keys.iter().zip(key_buf.iter()).all(|(a, b)| a == b);
                if !same_layout {
                    last_keys.clear();
                    last_keys.extend(key_buf.iter().map(|s| (*s).to_string()));
                    last_sql.clear();
                    last_sql.push_str("INSERT OR REPLACE INTO ");
                    last_sql.push_str(table);
                    last_sql.push_str(" (");
                    for (i, k) in key_buf.iter().enumerate() {
                        if i > 0 {
                            last_sql.push_str(", ");
                        }
                        last_sql.push_str(k);
                    }
                    last_sql.push_str(") VALUES (");
                    for i in 0..key_buf.len() {
                        if i > 0 {
                            last_sql.push_str(", ");
                        }
                        last_sql.push('?');
                    }
                    last_sql.push(')');
                    row_stmt = Some(conn.prepare(&last_sql)?);
                }
                if let Some(stmt) = &mut row_stmt {
                    stmt.execute(rusqlite::params_from_iter(val_buf.drain(..)))?;
                }
            }
        }
        conn.execute("DELETE FROM settings WHERE key = ?1", [WAITING])?;
        // SQLite keeps a value of the wrong type, and one such value stops the read of its whole list.
        for book in lib.db.books()? {
            lib.db.bookmarks(book.id)?;
        }
        lib.db.highlights(None)?;
        lib.db.reading()?;
        lib.db.columns()?;
        lib.db.searches().map(drop)
    };
    conn.execute_batch("BEGIN").map_err(fail)?;
    let written = write()
        .map_err(|e| format!("Could not read {RECORDS}: {e}"))
        .and_then(|()| import_shelves(lib, &records.shelves))
        .and_then(|()| conn.execute_batch("COMMIT").map_err(fail));
    if written.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    written.map(|()| missing)
}

/// Git keeps no empty folder and no order of folders.
fn import_shelves(lib: &Library, names: &[JsonSql]) -> Result<(), String> {
    let names: Vec<&str> = names.iter().filter_map(|name| if let Sql::Text(name) = &name.0 { Some(name.as_str()) } else { None }).collect();
    if names.is_empty() {
        return Ok(());
    }
    let shelves = lib.shelves();
    let there = pair(names.iter().copied(), &shelves.iter().map(|shelf| (shelf.as_str(), shelf)).collect());
    let mut order = Vec::new();
    for name in names {
        if let Some(&shelf) = there.get(name) {
            order.push(shelf.clone());
        } else {
            lib.add_shelf(name)?;
            order.push(clean(name));
        }
    }
    lib.db.set_setting(SHELF_ORDER, &json!(order).to_string()).map_err(fail)
}

/// A book with no file waits for it, but not one from the library of another reader: its record has no date.
fn waits(book: &ImportRow, path: &str) -> bool {
    let path = Path::new(path);
    book.get("added").is_some() && format_of(path).is_some() && path.components().all(|part| matches!(part, Component::Normal(_)))
}

fn run(root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    run_within(LIMIT, root, program, args)
}

fn run_within(limit: Duration, root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let step = format!("{program} {}", args.iter().find(|arg| !arg.starts_with('-') && !arg.contains('=')).unwrap_or(&args[0]));
    let mut command = Command::new(program);
    command.args(args).current_dir(root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // An app that starts from Finder does not get the folders of Homebrew.
    let path = env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    if let Ok(path) = env::join_paths(env::split_paths(&path).chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))) {
        command.env("PATH", path);
    }
    // The user does not see a question in the terminal, so git and ssh must fail and not ask.
    command.env("LANGUAGE", "en").env("GIT_TERMINAL_PROMPT", "0").env("SSH_ASKPASS", "/usr/bin/false").env("SSH_ASKPASS_REQUIRE", "force");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: without it, each command shows a console window on Windows.
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        // Without this, Git for Windows refuses a path of more than 260 characters, and a book can have a long name.
        command.env("GIT_CONFIG_COUNT", "1").env("GIT_CONFIG_KEY_0", "core.longpaths").env("GIT_CONFIG_VALUE_0", "true");
    }
    let child = command.spawn().map_err(|e| format!("Could not run {program}: {e}"))?;
    let mut stop = if cfg!(windows) { Command::new("taskkill") } else { Command::new("kill") };
    if cfg!(windows) {
        stop.args(["/F", "/T", "/PID", &child.id().to_string()]);
    } else {
        stop.args(["-TERM", "--", &format!("-{}", child.id())]);
    }
    let (send, done) = mpsc::channel();
    std::thread::spawn(move || send.send(child.wait_with_output()));
    let Ok(done) = done.recv_timeout(limit) else {
        // Git starts other programs, and they must stop too.
        let _ = stop.status();
        return Err(format!("{step}: it did not finish in {} minutes, so Ribbon stopped it. Examine the connection and try again.", limit.as_secs() / 60));
    };
    let done = done.map_err(|e| format!("Could not run {program}: {e}"))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    let said = said.lines().filter(|line| !line.starts_with("hint:")).collect::<Vec<_>>().join("\n");
    Err(format!("{step}: {}", if said.trim().is_empty() { "it failed" } else { said.trim() }))
}

fn has_origin(root: &Path) -> bool {
    root.join(".git").exists() && run(root, "git", &["remote", "get-url", "origin"]).is_ok()
}

fn has_records(root: &Path) -> bool {
    fs::read_to_string(root.join(RECORDS)).is_ok_and(|text| text.contains("\"books\""))
}

/// The library can be in a git repository of something else, and that one gets no backup.
pub fn is_on(root: &Path) -> bool {
    has_origin(root) && (root.join(LAST).exists() || has_records(root))
}

/// A link in a repository can point at a file outside the library, and Ribbon would write there.
fn refuse_links(root: &Path) -> Result<(), String> {
    let mut own: Vec<_> = [RECORDS, ".gitignore", ".ribbon", COVERS].iter().map(|name| root.join(name)).collect();
    own.extend(DB_FILES.iter().map(|name| root.join(name)));
    own.extend(fs::read_dir(root.join(COVERS)).into_iter().flatten().flatten().map(|entry| entry.path()));
    match own.iter().find(|path| path.is_symlink()) {
        Some(link) => Err(format!("{} is a link to a different place, so Ribbon does not use this library.", link.strip_prefix(root).unwrap_or(link).display())),
        None => Ok(()),
    }
}

fn read_rules(file: &Path) -> Result<String, String> {
    match fs::read_to_string(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        read => read.map_err(|e| format!("Could not read {}: {e}", file.display())),
    }
}

fn ignore_database(root: &Path) -> Result<(), String> {
    let file = root.join(".gitignore");
    let mut text = read_rules(&file)?;
    for name in DB_FILES.into_iter().chain([".DS_Store"]) {
        if !text.lines().any(|line| line == name) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(name);
            text.push('\n');
        }
    }
    write_if_changed(&file, text.as_bytes())
}

fn large_files(root: &Path) -> Vec<PathBuf> {
    let mut large = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten().filter(|entry| entry.file_name() != ".git") {
            let Ok(about) = entry.metadata() else { continue };
            if about.is_dir() {
                folders.push(entry.path());
            } else if about.is_file() && about.len() > LARGEST {
                large.push(entry.path());
            }
        }
    }
    large
}

/// The files that are not in the backup because GitHub refuses them.
pub fn left_out(root: &Path) -> Vec<String> {
    // The rules have no effect on a file that git has already, so ask git and not the rules.
    let others = run(root, "git", &["ls-files", "--others", "-z"]).unwrap_or_default();
    let large = |file: &&str| fs::metadata(root.join(file)).is_ok_and(|about| about.is_file() && about.len() > LARGEST);
    others.split('\0').filter(|file| !DB_FILES.contains(file)).filter(large).map(String::from).collect()
}

fn exclude_large(lib: &Library) -> Result<(), String> {
    let folder = lib.root.join(".git/info");
    // Git makes this folder from a template, and the user can have a different one.
    fs::create_dir_all(&folder).map_err(|e| format!("Could not make {}: {e}", folder.display()))?;
    let file = folder.join("exclude");
    let large: String = large_files(&lib.root).iter().map(|file| exclude(&lib.relative(file))).collect();
    let text = read_rules(&file)?;
    let mut rules = match text.split_once(LARGE_START) {
        Some((before, rest)) => before.to_string() + rest.split_once(LARGE_END).map_or(rest, |(_, after)| after),
        // Ribbon 0.2.0 wrote its lines with no marks.
        None => text.split_inclusive('\n').filter(|line| !large.split_inclusive('\n').any(|own| own == *line)).collect(),
    };
    if !large.is_empty() {
        if !rules.is_empty() && !rules.ends_with('\n') {
            rules.push('\n');
        }
        rules = rules + LARGE_START + &large + LARGE_END;
    }
    write_if_changed(&file, rules.as_bytes())
}

/// The rules have no effect on a file that git has already, and a rule of the user can overrule them.
fn keep_out(root: &Path) -> Result<(), String> {
    let tree = run(root, "git", &["write-tree"])?;
    let files = run(root, "git", &["ls-tree", "-r", "-l", "-z", tree.trim()])?;
    let out: Vec<&str> = files
        .split('\0')
        .filter_map(|file| {
            let (about, path) = file.split_once('\t')?;
            let large = about.rsplit(' ').next()?.parse::<u64>().is_ok_and(|size| size > GITHUB_LIMIT);
            (large || DB_FILES.contains(&path)).then_some(path)
        })
        .collect();
    if out.is_empty() {
        return Ok(());
    }
    // Git must find each path as it wrote it, so it does not compose the accents.
    let remove = ["-c", "core.precomposeunicode=false", "--literal-pathspecs", "rm", "--cached", "-q", "-f", "--"];
    run(root, "git", &[&remove[..], &out].concat()).map(drop)
}

/// GitHub refuses each push that has a commit with a file it does not take, also when a later commit removes the file.
/// Only the commits of Ribbon after the last one of the user go.
fn undo_large_commits(root: &Path) -> Result<(), String> {
    if run(root, "git", &["rev-parse", "-q", "--verify", "HEAD"]).is_err() {
        return Ok(());
    }
    let new = run(root, "git", &["rev-list", "--objects", &format!("--filter=blob:limit={}", GITHUB_LIMIT + 1), "--filter-print-omitted", "HEAD", "--not", "--remotes=origin"])?;
    if !new.lines().any(|object| object.starts_with('~')) {
        return Ok(());
    }
    let commits = run(root, "git", &["log", "--no-show-signature", "--format=%H %s", "HEAD", "--not", "--remotes=origin"])?;
    if let Some((commit, _)) = commits.lines().filter_map(|line| line.split_once(' ')).find(|(_, message)| *message != MESSAGE) {
        return run(root, "git", &["reset", "-q", "--soft", commit]).map(drop);
    }
    let branch = run(root, "git", &["symbolic-ref", "--short", "HEAD"])?;
    match run(root, "git", &["merge-base", "HEAD", &format!("refs/remotes/origin/{}", branch.trim())]) {
        Ok(pushed) => run(root, "git", &["reset", "-q", "--soft", pushed.trim()]),
        Err(_) => run(root, "git", &["update-ref", "-d", "HEAD"]),
    }
    .map(drop)
}

fn commit(lib: &Library) -> Result<bool, String> {
    let root = &lib.root;
    if lib.db.setting(WAITING).is_some() {
        return Err(format!("Ribbon has not read the records in {RECORDS} yet, so it does not write over them. Correct that file, or remove it, and start Ribbon again."));
    }
    refuse_links(root)?;
    ignore_database(root)?;
    // Books and covers are compressed already. By default, git compresses each one two times and compares it with the others.
    let first = run(root, "git", &["rev-parse", "-q", "--verify", "HEAD"]).is_err();
    let as_is: &[&str] = if first { &["-c", "core.compression=0", "-c", "core.bigFileThreshold=32k"] } else { &[] };
    // A book can move while git reads the files, and then its records have the old path.
    loop {
        let books = lib.db.book_paths().map_err(fail)?;
        export(lib)?;
        exclude_large(lib)?;
        let added = run(root, "git", &[as_is, &["add", "-A"]].concat()).and_then(|_| keep_out(root));
        let now: FastSet<_> = lib.db.book_paths().map_err(fail)?.into_iter().collect();
        if books.iter().all(|book| now.contains(book)) {
            added?;
            break;
        }
    }
    undo_large_commits(root)?;
    if run(root, "git", &["diff", "--cached", "--name-only"])?.trim().is_empty() {
        return Ok(false);
    }
    // A machine where git does not know its user still makes the commit.
    let named = run(root, "git", &["config", "user.email"]).is_ok_and(|email| !email.trim().is_empty());
    let who: &[&str] = if named { &[] } else { &["-c", "user.name=Ribbon", "-c", "user.email=ribbon@localhost"] };
    run(root, "git", &[who, &["commit", "--no-gpg-sign", "-q", "-m", MESSAGE]].concat())?;
    Ok(true)
}

/// The file that keeps the time of the last backup. It is inside `.git`, so that the time
/// is not itself a change to back up.
const LAST: &str = ".git/ribbon-backup";

pub fn last(root: &Path) -> Option<i64> {
    fs::read_to_string(root.join(LAST)).ok()?.trim().parse().ok()
}

pub fn save(lib: &Library, now: i64) -> Result<(), String> {
    commit(lib)?;
    push(&lib.root, &["origin", "HEAD"])?;
    write_if_changed(&lib.root.join(LAST), now.to_string().as_bytes())
}

fn push(root: &Path, to: &[&str]) -> Result<(), String> {
    // Git can have no password for GitHub when gh has one.
    run(root, "git", &[&["-c", "credential.helper=!gh auth git-credential", "push", "-q"], to].concat()).map_err(sign_in).map(drop)
}

fn sign_in(why: String) -> String {
    let refused = ["could not read Username", "could not read Password", "Authentication failed", "HTTP 401"];
    if refused.iter().any(|said| why.contains(said)) { SIGN_IN.to_string() } else { new_host(why) }
}

/// A key that changed can be an attack, so the user must see what SSH says about it.
fn new_host(why: String) -> String {
    if why.contains("Host key verification failed") && !why.contains("IDENTIFICATION HAS CHANGED") { NEW_HOST.to_string() } else { why }
}

pub fn start(lib: &Library, name: &str, now: i64) -> Result<(), String> {
    let root = &lib.root;
    if has_origin(root) && !is_on(root) {
        return Err("The library folder is a git repository that Ribbon did not make, so Ribbon does not push to it. To make a backup, run git remote remove origin in that folder, then try again.".into());
    }
    // "gh auth status" also fails when a different account has a problem, or with no connection.
    run(root, "gh", &["auth", "token"]).map_err(|e| if e.starts_with("Could not run") { "Ribbon uses the GitHub tool, gh, for the backup. Install it from cli.github.com.".to_string() } else { SIGN_IN.to_string() })?;
    if !root.join(".git").exists() {
        run(root, "git", &["init", "-q", "-b", "main"])?;
    }
    commit(lib)?;
    if is_on(root) {
        return save(lib, now);
    }
    let made = run(root, "gh", &["repo", "create", name, "--private", "--source", ".", "--remote", "origin", "--push"]);
    match made {
        Err(why) if why.contains("already exists") => {
            let about = run(root, "gh", &["repo", "view", name, "--json", "isPrivate,url,sshUrl", "--jq", ".isPrivate, .url, .sshUrl"]).map_err(sign_in)?;
            let ["true", url, ssh_url] = about.lines().collect::<Vec<_>>()[..] else {
                return Err(format!("GitHub has a repository called {name} that is not private. Make it private or choose another name."));
            };
            let host = url.split('/').nth(2).unwrap_or_default();
            let ssh = run(root, "gh", &["config", "get", "git_protocol", "--host", host]).is_ok_and(|protocol| protocol.trim() == "ssh");
            run(root, "git", &["remote", "add", "origin", &if ssh { ssh_url.to_string() } else { format!("{url}.git") }])?;
            if let Err(why) = push(root, &["-u", "origin", "HEAD"]) {
                let _ = run(root, "git", &["remote", "remove", "origin"]);
                return Err(if why.contains("[rejected]") { format!("GitHub has a repository called {name} with other things in it. Choose another name.") } else { why });
            }
        }
        made => drop(made.map_err(sign_in)?),
    }
    write_if_changed(&root.join(LAST), now.to_string().as_bytes())
}

pub fn restore(repository: &str, into: &Path, books_only: bool) -> Result<(), String> {
    let parent = into.parent().ok_or("The library needs a folder to go in.")?;
    fs::create_dir_all(parent).map_err(fail)?;
    run(parent, "gh", &["repo", "clone", repository, &into.to_string_lossy(), "--", "-q"]).map_err(new_host)?;
    let checked = refuse_links(into).and_then(|()| match books_only {
        true => only_books(into),
        false if has_records(into) => Ok(()),
        false => Err(format!("{repository} is not a backup of a Ribbon library. Examine the name and try again.")),
    });
    checked.inspect_err(|_| drop(fs::remove_dir_all(into)))
}

fn only_books(root: &Path) -> Result<(), String> {
    fs::remove_dir_all(root.join(".git")).map_err(fail)?;
    for name in DB_FILES {
        match fs::remove_file(root.join(name)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(format!("Could not remove {name}: {e}")),
            _ => {}
        }
    }
    let file = root.join(RECORDS);
    let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
    let mut records: serde_json::Map<String, Value> = serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))?;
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
    use crate::library::db::{Bookmark, Highlight, Place, Read, Status};
    use crate::state::App;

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

        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&first, "git", &["remote", "add", "origin", &remote.to_string_lossy()]).unwrap();
        for (key, value) in [("commit.gpgsign", "true"), ("gpg.format", "openpgp"), ("gpg.program", "false")] {
            run(&first, "git", &["config", key, value]).unwrap();
        }
        assert_eq!(last(&first), None);
        save(&lib, 40).unwrap();
        assert_eq!(last(&first), Some(40));
        assert!(!commit(&lib).unwrap(), "nothing changed, so there is nothing to commit");

        run(&scratch, "git", &["clone", "-q", &remote.to_string_lossy(), "second"]).unwrap();
        assert!(DB_FILES.iter().all(|name| !second.join(name).exists()));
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
    fn an_import_that_stopped_runs_again_and_no_backup_goes_over_its_records() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-again-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second, remote) = (scratch.join("first"), scratch.join("second"), scratch.join("remote.git"));
        let lib = Library::open(&first).unwrap();
        fs::write(first.join("heart.fb2"), BOOK).unwrap();
        lib.sync(10).unwrap();
        let mark = |lib: &Library, text: &str| {
            let book = lib.db.books().unwrap()[0].id;
            lib.db.add_highlight(&Highlight { book, text: text.into(), created: 20, ..Highlight::default() }).unwrap();
        };
        mark(&lib, "Nellie");
        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&first, "git", &["remote", "add", "origin", &remote.to_string_lossy()]).unwrap();
        fs::write(first.join(".gitignore"), format!("{DB_NAME}*\n")).unwrap();
        save(&lib, 40).unwrap();
        run(&scratch, "git", &["clone", "-q", &remote.to_string_lossy(), "second"]).unwrap();
        let open = || {
            let mut app = crate::state::App::blank(scratch.clone());
            app.open_library(&second);
            app
        };
        let marks = |app: &crate::state::App| app.data.highlights.iter().map(|h| h.text.clone()).collect::<Vec<_>>();

        drop(Library::open(&second).unwrap());
        assert_eq!(marks(&open()), ["Nellie"], "the app stopped before the first book came in");

        fs::remove_file(second.join(DB_NAME)).unwrap();
        let cut = Library::open(&second).unwrap();
        assert!(awaits_records(&cut).unwrap());
        cut.sync(30).unwrap();
        drop(cut);
        assert_eq!(marks(&open()), ["Nellie"], "the app stopped before the records came in");

        fs::remove_file(second.join(DB_NAME)).unwrap();
        let good = fs::read(second.join(RECORDS)).unwrap();
        fs::write(second.join(RECORDS), "<<<<<<< HEAD").unwrap();
        let app = open();
        assert!(app.notice.is_some() && app.data.highlights.is_empty());
        let copy = app.lib.as_ref().unwrap();
        assert!(save(copy, 50).is_err());
        assert_eq!(fs::read(second.join(RECORDS)).unwrap(), b"<<<<<<< HEAD");
        mark(copy, "yawl");
        fs::write(second.join(RECORDS), good).unwrap();
        let mut app = open();
        assert_eq!((app.notice.take(), marks(&app).len()), (None, 2));
        save(app.lib.as_ref().unwrap(), 60).unwrap();
        mark(app.lib.as_ref().unwrap(), "later");
        assert_eq!(marks(&open()).len(), 3, "the records come in one time only");
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn records_wait_for_a_shelf_that_cannot_be_made() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-shelf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("heart.fb2"), BOOK).unwrap();
        let records = json!({"books": [{"path": "heart.fb2", "rating": 4}], "shelves": ["Sea", "To lend"], "bookmarks": [{"book": "heart.fb2", "chapter": 0, "block": 0, "offset": 0, "created": 20}]});
        fs::write(scratch.join(RECORDS), records.to_string()).unwrap();
        fs::write(scratch.join("To lend"), "in the way").unwrap();
        let open = || {
            let mut app = crate::state::App::blank(scratch.clone());
            app.open_library(&scratch);
            let marks = app.lib.as_ref().unwrap().db.bookmarks(app.data.books[0].id).unwrap().len();
            (app.notice.is_some(), marks, app.data.books[0].rating, app.data.shelves.len())
        };
        assert_eq!(open(), (true, 0, 0, 1));
        assert!(commit(&Library::open(&scratch).unwrap()).is_err());
        fs::remove_file(scratch.join("To lend")).unwrap();
        assert_eq!(open(), (false, 1, 4, 2));
        assert_eq!(open(), (false, 1, 4, 2));
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn records_find_their_books_after_git_changes_the_paths() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-paths-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second) = (scratch.join("first"), scratch.join("second"));
        let lib = Library::open(&first).unwrap();
        let long = format!("{}/{}.fb2", "s".repeat(30), "n".repeat(216));
        for path in ["Re\u{301}cits/one.fb2", "fiction/two.fb2", &long] {
            fs::create_dir_all(first.join(path).parent().unwrap()).unwrap();
            fs::write(first.join(path), BOOK).unwrap();
        }
        lib.sync(10).unwrap();
        for book in lib.db.books().unwrap() {
            let name = book.path.rsplit('/').next().unwrap();
            lib.db.add_highlight(&Highlight { book: book.id, note: name.into(), ..Highlight::default() }).unwrap();
            lib.db.set_cover(book.id, name.as_bytes()).unwrap();
        }
        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&first, "git", &["remote", "add", "origin", "../remote.git"]).unwrap();
        save(&lib, 40).unwrap();
        fs::rename(first.join("fiction"), first.join("Fiction")).unwrap();
        lib.sync(20).unwrap();
        save(&lib, 50).unwrap();

        run(&scratch, "git", &["clone", "-q", "remote.git", "second"]).unwrap();
        let mut app = App::blank(scratch.clone());
        app.open_library(&second);
        assert_eq!(app.notice, None);
        let copy = app.lib.as_ref().unwrap();
        let marks = copy.db.highlights(None).unwrap();
        assert_eq!((copy.db.books().unwrap().len(), marks.len()), (3, 3));
        for book in copy.db.books().unwrap() {
            let name = book.path.rsplit('/').next().unwrap();
            assert_eq!(book.added, 10, "{name}");
            assert_eq!(copy.db.cover(book.id).unwrap().unwrap(), name.as_bytes());
            assert!(marks.iter().any(|mark| mark.book == book.id && mark.note == name));
        }
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn records_agree_while_a_book_moves() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-moves-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        let meta = Meta { title: "T".into(), tags: vec!["sea".into()], ..Meta::default() };
        let id = lib.db.add_book("0.fb2", "fb2", &meta, (0, 0), None, 10).unwrap();
        std::thread::scope(|scope| {
            let app = scope.spawn(|| {
                let app = Library::open(&scratch).unwrap();
                for n in 0..5_000 {
                    app.db.set_path(id, &format!("{n}.fb2")).unwrap();
                }
            });
            while !app.is_finished() {
                export(&lib).unwrap();
                let records: Value = serde_json::from_str(&fs::read_to_string(scratch.join(RECORDS)).unwrap()).unwrap();
                assert_eq!(records["books"][0]["path"], records["tags"][0]["book"]);
            }
        });
        let _ = fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[test]
    fn a_book_that_moves_while_git_reads_it_is_in_the_records() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-gap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let root = scratch.join("library");
        let lib = Library::open(&root).unwrap();
        fs::write(root.join("heart.fb2"), BOOK).unwrap();
        lib.sync(10).unwrap();
        run(&root, "git", &["init", "-q", "-b", "main"]).unwrap();
        fs::write(root.join(".gitattributes"), "*.fb2 filter=wait").unwrap();
        run(&root, "git", &["config", "filter.wait.clean", "touch ../reads; until [ -e ../moved ]; do sleep 0.01; done; cat"]).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in (0..2_000).take_while(|_| !scratch.join("reads").exists()) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let app = Library::open(&root).unwrap();
                app.shelve(&app.db.books().unwrap(), "Sea").unwrap();
                fs::write(scratch.join("moved"), "").unwrap();
            });
            commit(&lib).unwrap();
        });
        assert_eq!(run(&root, "git", &["ls-files", "*.fb2"]).unwrap(), "Sea/heart.fb2\n");
        assert!(run(&root, "git", &["show", "HEAD:library.json"]).unwrap().contains("\"Sea/heart.fb2\""));
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn shelves_and_tags_come_back_in_their_order() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second) = (scratch.join("first"), scratch.join("second"));
        let lib = Library::open(&first).unwrap();
        for (shelf, book) in [("Sea", Some("a.fb2")), ("To lend", None), ("Re\u{301}cits", Some("b.fb2")), ("Arctic", Some("c.fb2"))] {
            lib.add_shelf(shelf).unwrap();
            // Windows can give the same creation time to two folders made one after the other.
            std::thread::sleep(Duration::from_millis(50));
            if let Some(book) = book {
                fs::write(first.join(shelf).join(book), BOOK).unwrap();
            }
        }
        lib.sync(10).unwrap();
        let tags = ["theology", "prayer", "Zeal"].map(String::from);
        for book in lib.db.books().unwrap() {
            lib.db.set_meta(book.id, &Meta { title: "T".into(), tags: tags.to_vec(), ..Meta::default() }).unwrap();
        }
        run(&first, "git", &["init", "-q", "-b", "main"]).unwrap();
        commit(&lib).unwrap();

        run(&scratch, "git", &["clone", "-q", "first", "second"]).unwrap();
        only_books(&second).unwrap();
        let copy = Library::open(&second).unwrap();
        copy.sync(30).unwrap();
        import(&copy).unwrap();
        assert!(copy.db.books().unwrap().iter().all(|book| book.tags == tags));
        copy.add_shelf("Attic").unwrap();
        let shelves: Vec<String> = copy.shelves().iter().map(|shelf| fold(shelf)).collect();
        assert_eq!(shelves, ["sea", "to lend", "r\u{e9}cits", "arctic", "attic"]);
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_large_book_with_an_accent_stays_out_of_the_commit() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-large-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        for path in ["E\u{301}norme.fb2", "Poe\u{301}sie/big.fb2", "\u{c9}tude.fb2"] {
            fs::create_dir_all(scratch.join(path).parent().unwrap()).unwrap();
            fs::File::create(scratch.join(path)).unwrap().set_len(LARGEST + 1).unwrap();
        }
        run(&scratch, "git", &["init", "-q", "-b", "main"]).unwrap();
        commit(&lib).unwrap();
        assert_eq!(run(&scratch, "git", &["ls-files", "*.fb2"]).unwrap(), "");
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_large_file_leaves_the_commits_that_github_does_not_have() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-blocked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let root = scratch.join("library");
        let git = |args: &[&str]| run(&root, "git", args).unwrap();
        let grow = |name: &str| fs::File::create(root.join(name)).unwrap().set_len(105_000_000).unwrap();
        let commit_as = |message: &str, files: &str| {
            git(&["add", "-f", files]);
            git(&["-c", "user.name=Ada", "-c", "user.email=ada@localhost", "commit", "--no-gpg-sign", "-q", "-m", message]);
        };
        let files = |commit: &str| run(&root, "git", &["ls-tree", "-r", "--name-only", "-z", commit]).unwrap().replace('\0', "\n");
        let lib = Library::open(&root).unwrap();
        fs::create_dir_all(root.join("Sea/Atlas")).unwrap();
        fs::write(root.join("Sea/Atlas/[Map] caf\u{e9}.pdf"), "small").unwrap();
        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "origin", "../remote.git"]);

        grow("talk.mp3");
        commit_as(MESSAGE, "-A");
        assert!(files("HEAD").contains("library.db\n"));
        save(&lib, 10).unwrap();
        assert_eq!(git(&["rev-list", "--count", "origin/main"]), "1\n", "the first commit had the large file");
        assert_eq!(files("origin/main"), ".gitignore\nSea/Atlas/[Map] caf\u{e9}.pdf\nlibrary.json\n");

        grow("Sea/Atlas/[Map] caf\u{e9}.pdf");
        fs::write(root.join(".gitignore"), "!*.mp3\n").unwrap();
        commit_as(MESSAGE, "-A");
        fs::write(root.join("notes.txt"), "new").unwrap();
        save(&lib, 20).unwrap();
        assert_eq!(git(&["rev-list", "--count", "origin/main"]), "2\n", "a pushed commit stays");
        assert_eq!(files("origin/main"), ".gitignore\nlibrary.json\nnotes.txt\n");
        assert!(root.join("talk.mp3").exists() && root.join("Sea/Atlas/[Map] caf\u{e9}.pdf").exists());
        assert!(!commit(&lib).unwrap());

        fs::write(root.join("mine.txt"), "mine").unwrap();
        commit_as("My own commit", "mine.txt");
        commit_as(MESSAGE, "-A");
        save(&lib, 30).unwrap();
        assert_eq!(git(&["log", "-1", "--format=%s", "origin/main"]), "My own commit\n", "only the commit of Ribbon goes");

        commit_as("My own commit", "-A");
        assert!(commit(&lib).unwrap());
        assert_eq!(git(&["rev-list", "--count", "HEAD"]), "5\n", "a commit of the user stays");
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_file_that_git_has_already_is_not_left_out() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-left-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        run(&scratch, "git", &["init", "-q"]).unwrap();
        let resize = |name: &str, size: u64| fs::File::create(scratch.join(name)).unwrap().set_len(size).unwrap();
        fs::create_dir(scratch.join("Sea")).unwrap();
        resize("grew.pdf", 5);
        commit(&lib).unwrap();
        assert!(left_out(&scratch).is_empty());
        resize("grew.pdf", LARGEST + 1);
        resize("Sea/new “é”.pdf", LARGEST + 1);
        commit(&lib).unwrap();
        assert_eq!(left_out(&scratch), ["Sea/new “é”.pdf"]);
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_exclude_file_keeps_the_rules_of_the_user() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-exclude-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        let rules = || fs::read_to_string(scratch.join(".git/info/exclude")).unwrap();
        let resize = |name: &str, size: u64| fs::File::create(scratch.join(name)).unwrap().set_len(size).unwrap();
        exclude_large(&lib).unwrap();
        resize("big.pdf", LARGEST + 1);
        fs::write(scratch.join(".git/info/exclude"), "private/\n/big.pdf\n*.tmp").unwrap();
        exclude_large(&lib).unwrap();
        assert_eq!(rules(), format!("private/\n*.tmp\n{LARGE_START}/big.pdf\n{LARGE_END}"));
        fs::write(scratch.join(".git/info/exclude"), rules() + "diary.txt\n").unwrap();
        resize("big.pdf", 5);
        exclude_large(&lib).unwrap();
        assert_eq!(rules(), "private/\n*.tmp\ndiary.txt\n");
        let _ = fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_waits_is_stopped_with_its_children() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-limit-{}", std::process::id()));
        fs::create_dir_all(&scratch).unwrap();
        assert!(run_within(Duration::from_millis(500), &scratch, "sh", &["-c", "sleep 60 & echo $! > child; wait"]).is_err());
        let child = fs::read_to_string(scratch.join("child")).unwrap();
        let stopped = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            run(&scratch, "kill", &["-0", child.trim()]).is_err()
        });
        assert!(stopped);
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_failure_names_its_step_and_its_cause() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-said-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let root = scratch.join("first");
        let lib = Library::open(&root).unwrap();
        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        run(&root, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&root, "git", &["remote", "add", "origin", "../remote.git"]).unwrap();
        save(&lib, 10).unwrap();
        run(&scratch, "git", &["clone", "-q", "remote.git", "second"]).unwrap();
        let other = Library::open(&scratch.join("second")).unwrap();
        other.db.set_setting("layout", "table").unwrap();
        save(&other, 20).unwrap();
        lib.db.set_setting("layout", "covers").unwrap();
        let why = save(&lib, 30).unwrap_err();
        assert!(why.starts_with("git push: ") && why.contains("[rejected]") && !why.contains("hint:"), "{why}");
        let why = run(&root, "git", &["-c", "user.name=Ribbon", "commit", "-q", "--file", "none"]).unwrap_err();
        assert!(why.starts_with("git commit: "), "{why}");
        let unknown = "git push: No ED25519 host key is known for github.com and you have requested strict checking.\nHost key verification failed.";
        assert_eq!(sign_in(unknown.into()), NEW_HOST);
        let changed = "git push: @ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.";
        assert_eq!(sign_in(changed.into()), changed);
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_path_with_two_possible_books_gets_none() {
        let there: FastMap<&str, i64> = [("Sea/a", 1), ("sea/b", 2), ("SEA/b", 3), ("sea/c", 4), ("\u{c9}mile", 5)].into_iter().collect();
        let found = pair(["Sea/a", "sea/A", "Sea/b", "Sea/c", "SEA/c", "e\u{301}mile", "none"].into_iter(), &there);
        assert_eq!(found, [("Sea/a", 1), ("e\u{301}mile", 5)].into_iter().collect());
    }

    #[test]
    fn a_book_with_no_file_keeps_its_records_and_waits_for_the_file() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-waiting-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let (first, second) = (scratch.join("first"), scratch.join("second"));
        let lib = Library::open(&first).unwrap();
        fs::create_dir_all(first.join("Sea")).unwrap();
        for path in ["Sea/big.fb2", "small.fb2"] {
            fs::write(first.join(path), BOOK).unwrap();
        }
        lib.sync(10).unwrap();
        let column = lib.db.add_column("Source").unwrap();
        for book in lib.db.books().unwrap() {
            lib.db.add_highlight(&Highlight { book: book.id, note: book.path.clone(), ..Highlight::default() }).unwrap();
            lib.db.set_cover(book.id, book.path.as_bytes()).unwrap();
            lib.db.set_cell(book.id, column, "Gutenberg").unwrap();
        }
        export(&lib).unwrap();
        let records = fs::read_to_string(first.join(RECORDS)).unwrap();

        fs::create_dir_all(second.join(COVERS)).unwrap();
        for name in ["small.fb2", RECORDS, ".ribbon/covers/Sea%2Fbig.fb2.jpg", ".ribbon/covers/small.fb2.jpg"] {
            fs::copy(first.join(name), second.join(name)).unwrap();
        }
        let mut app = App::blank(scratch.clone());
        app.open_library(&second);
        assert!(app.notice.as_ref().is_some_and(|notice| notice.ends_with(": Sea/big.fb2")));
        let copy = app.lib.as_ref().unwrap();
        export(copy).unwrap();
        assert_eq!(fs::read_to_string(second.join(RECORDS)).unwrap(), records);
        assert!(second.join(".ribbon/covers/Sea%2Fbig.fb2.jpg").exists());

        fs::copy(first.join("Sea/big.fb2"), second.join("big.fb2")).unwrap();
        copy.sync(40).unwrap();
        let books = copy.db.books().unwrap();
        assert_eq!(books.len(), 2);
        let big = books.iter().find(|book| book.path == "big.fb2").unwrap();
        assert_eq!((big.added, big.has_cover, big.custom.len()), (10, true, 1));
        assert!(copy.db.highlights(None).unwrap().iter().any(|mark| mark.book == big.id && mark.note == "Sea/big.fb2"));
        let _ = fs::remove_dir_all(&scratch);
    }

    /// Two books with covers, with all that a reader adds to them, and their backup in the folder.
    fn backed_up(root: &Path) -> Library {
        let _ = fs::remove_dir_all(root);
        let lib = Library::open(root).unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(200, 300, |x, y| image::Rgb([(x * y) as u8, (x ^ y) as u8, (x * 7 + y * 13) as u8])).write_to(&mut cover, image::ImageFormat::Jpeg).unwrap();
        let cover = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, cover.into_inner());
        for file in ["heart.fb2", "lord.fb2"] {
            let cover = format!("<binary id=\"c\" content-type=\"image/jpeg\">{cover}</binary></FictionBook>");
            fs::write(root.join(file), BOOK.replace("</title-info>", "<coverpage><image l:href=\"#c\"/></coverpage></title-info>").replace("</FictionBook>", &cover)).unwrap();
        }
        lib.sync(10).unwrap();
        let place = Place { chapter: 0, block: 0, offset: 4 };
        let column = lib.db.add_column("Source").unwrap();
        for book in lib.db.books().unwrap() {
            assert!(book.has_cover && book.words.is_some());
            lib.db.set_meta(book.id, &Meta { title: format!("My {}", book.path), tags: vec!["sea".into()], ..Meta::default() }).unwrap();
            lib.db.save_place(book.id, place, 0.5, &Default::default(), 20).unwrap();
            lib.db.add_highlight(&Highlight { book: book.id, start: place, end: place, text: "Nellie".into(), note: "A yawl. ".repeat(5_000), created: 20, ..Highlight::default() }).unwrap();
            lib.db.add_bookmark(&Bookmark { book: book.id, place, created: 20, ..Bookmark::default() }).unwrap();
            lib.db.add_reading(Read { book: book.id, day: 739_000, seconds: 600, words: 2_400 }).unwrap();
            lib.db.set_cell(book.id, column, "Gutenberg").unwrap();
        }
        lib.db.save_search("Sea", "tag:sea").unwrap();
        lib.db.set_setting("layout", "table").unwrap();
        export(&lib).unwrap();
        lib
    }

    fn open_without_database(root: &Path) -> App {
        for name in DB_FILES {
            let _ = fs::remove_file(root.join(name));
        }
        let mut app = App::blank(root.to_path_buf());
        app.open_library(root);
        app
    }

    fn rows(lib: &Library) -> Vec<String> {
        let dump = |table: &str| {
            let mut all = lib.db.conn.prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2")).unwrap();
            let width = all.column_count();
            all.query_map([], |row| (0..width).map(|i| row.get(i)).collect::<rusqlite::Result<Vec<Sql>>>()).unwrap().map(|row| format!("{table} {:?}", row.unwrap())).collect::<Vec<_>>()
        };
        ["books", "tags", "columns", "cells", "highlights", "bookmarks", "reading", "searches", "settings"].into_iter().flat_map(dump).collect()
    }

    #[test]
    fn a_restored_library_has_the_rows_that_it_had() {
        let root = std::env::temp_dir().join(format!("ribbon-same-rows-{}", std::process::id()));
        let before = rows(&backed_up(&root));
        let app = open_without_database(&root);
        assert_eq!(app.notice, None);
        assert!(rows(app.lib.as_ref().unwrap()) == before);

        // What a backup does not tell comes from the book.
        fs::remove_file(root.join(COVERS).join("heart.fb2.jpg")).unwrap();
        let mut records: Value = serde_json::from_str(&fs::read_to_string(root.join(RECORDS)).unwrap()).unwrap();
        records["books"][1].as_object_mut().unwrap().remove("words");
        records["books"][1]["size"] = json!(1);
        fs::write(root.join(RECORDS), records.to_string()).unwrap();
        let app = open_without_database(&root);
        assert_eq!(app.notice, None);
        assert!(rows(app.lib.as_ref().unwrap()) == before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restore_on_a_full_disk_is_whole_after_a_later_opening() {
        let root = std::env::temp_dir().join(format!("ribbon-full-disk-{}", std::process::id()));
        let before = rows(&backed_up(&root));
        for name in DB_FILES {
            let _ = fs::remove_file(root.join(name));
        }
        let copy = Library::open(&root).unwrap();
        for pages in (1..).step_by(4) {
            let used: i64 = copy.db.conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
            copy.db.conn.query_row(&format!("PRAGMA max_page_count = {}", used + pages), [], |_| Ok(())).unwrap();
            assert!(awaits_records(&copy).unwrap_or(true));
            if import_first(&copy) || copy.sync(30).is_ok() && import(&copy).is_ok() {
                assert!(pages > 1);
                break;
            }
        }
        copy.sync(30).unwrap();
        assert!(!awaits_records(&copy).unwrap());
        assert!(rows(&copy) == before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn broken_records_leave_the_books_of_the_folder() {
        let root = std::env::temp_dir().join(format!("ribbon-broken-records-{}", std::process::id()));
        drop(backed_up(&root));
        let mut records: Value = serde_json::from_str(&fs::read_to_string(root.join(RECORDS)).unwrap()).unwrap();
        records["books"][1]["title"] = Value::Null;
        fs::write(root.join(RECORDS), records.to_string()).unwrap();
        let app = open_without_database(&root);
        assert!(app.notice.as_ref().is_some_and(|why| why.starts_with("Could not read library.json")));
        let lib = app.lib.as_ref().unwrap();
        let books = lib.db.books().unwrap();
        assert_eq!(books.len(), 2);
        assert!(books.iter().all(|b| b.title == "Heart of Darkness" && b.has_cover && b.words.is_some()));
        assert!(awaits_records(lib).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_book_of_this_reader_inside_the_library_waits() {
        let waits = |book: Value| waits(&serde_json::from_value(book.clone()).unwrap(), book["path"].as_str().unwrap());
        assert!(waits(json!({"path": "Sea/big.fb2", "added": 10})));
        assert!(!waits(json!({"path": "Sea/big.fb2"})));
        for path in ["", "../thesis.epub", "Sea/../../thesis.epub", "/thesis.epub", "Sea"] {
            assert!(!waits(json!({"path": path, "added": 10})), "{path}");
        }
    }

    #[test]
    fn a_repository_of_something_else_gets_no_backup() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-foreign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let root = scratch.join("Ribbon");
        let lib = Library::open(&root).unwrap();
        run(&scratch, "git", &["init", "-q", "--bare", "-b", "main", "remote.git"]).unwrap();
        run(&root, "git", &["init", "-q", "-b", "main"]).unwrap();
        run(&root, "git", &["remote", "add", "origin", "../remote.git"]).unwrap();
        fs::write(root.join(".gitignore"), "target/").unwrap();
        assert!(!is_on(&root));
        assert!(start(&lib, "ribbon-library", 5).is_err());
        assert_eq!(run(&scratch.join("remote.git"), "git", &["branch", "--list"]).unwrap(), "");
        assert!(!root.join(RECORDS).exists());

        export(&lib).unwrap();
        assert!(is_on(&root), "a clone of a backup has its records");
        save(&lib, 6).unwrap();
        let ignored = fs::read_to_string(root.join(".gitignore")).unwrap();
        assert!(ignored.starts_with("target/\nlibrary.db\n"));
        let _ = fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[test]
    fn a_library_with_a_link_out_of_its_folder_is_refused() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-links-{}", std::process::id()));
        for name in [RECORDS, ".gitignore", ".ribbon", COVERS, ".ribbon/covers/heart.fb2.jpg", DB_NAME] {
            let _ = fs::remove_dir_all(&scratch);
            let link = scratch.join("library").join(name);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            assert!(refuse_links(&scratch.join("library")).is_ok());
            std::os::unix::fs::symlink(scratch.join("outside"), &link).unwrap();
            assert!(refuse_links(&scratch.join("library")).is_err(), "{name}");
        }
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn backup_keeps_distinct_covers_escaped_excludes_and_resilient_import() {
        assert_ne!(cover_file("A/B.fb2"), cover_file("A__B.fb2"));
        assert_eq!(escape_exclude("Anthology [Vol 1].epub"), "/Anthology \\[Vol 1\\].epub\n");

        let scratch = std::env::temp_dir().join(format!("ribbon-backup-inv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        let book = "<FictionBook><description><title-info><book-title>T</book-title></title-info></description><body><section><p>Hi.</p></section></body></FictionBook>";
        fs::create_dir_all(scratch.join("A")).unwrap();
        fs::write(scratch.join("A/B.fb2"), book).unwrap();
        fs::write(scratch.join("A__B.fb2"), book).unwrap();
        lib.sync(10).unwrap();
        for b in lib.db.books().unwrap() {
            lib.db.set_cover(b.id, b.path.as_bytes()).unwrap();
        }
        export(&lib).unwrap();
        let covers: Vec<_> = fs::read_dir(scratch.join(COVERS)).unwrap().flatten().collect();
        assert_eq!(covers.len(), 2);

        let mut records: Value = serde_json::from_str(&fs::read_to_string(scratch.join(RECORDS)).unwrap()).unwrap();
        records["books"][0]["id"] = json!(999);
        records["cells"] = json!([{"book": "A/B.fb2", "col": "Missing", "value": "x"}]);
        records["tags"] = json!([{"book": "A/B.fb2", "tag": "sea"}]);
        fs::write(scratch.join(RECORDS), serde_json::to_string(&records).unwrap()).unwrap();
        import(&lib).unwrap();
        let b = lib.db.books().unwrap().into_iter().find(|b| b.path == "A/B.fb2").unwrap();
        assert_eq!(b.tags, ["sea"]);
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn records_with_a_value_of_the_wrong_type_do_not_hide_the_books() {
        let scratch = std::env::temp_dir().join(format!("ribbon-backup-types-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let lib = Library::open(&scratch).unwrap();
        fs::write(scratch.join("heart.fb2"), BOOK).unwrap();
        lib.sync(10).unwrap();
        lib.db.add_bookmark(&crate::library::db::Bookmark { book: lib.db.books().unwrap()[0].id, ..Default::default() }).unwrap();
        export(&lib).unwrap();
        let good: Value = serde_json::from_str(&fs::read_to_string(scratch.join(RECORDS)).unwrap()).unwrap();
        for (list, field, value, fits) in [
            ("books", "series_index", json!("2"), true),
            ("books", "series_index", json!("II"), false),
            ("books", "rating", json!(300), false),
            ("books", "added", json!(1.5), false),
            ("bookmarks", "page", json!("ix"), false),
        ] {
            let mut records = good.clone();
            records["books"][0]["title"] = json!(field);
            records[list][0][field] = value;
            fs::write(scratch.join(RECORDS), records.to_string()).unwrap();
            let came = import(&lib);
            let books = lib.db.books().unwrap();
            assert_eq!((came.is_ok(), books[0].title == field), (fits, fits), "{field}");
            assert!(lib.db.bookmarks(books[0].id).is_ok());
            lib.db.set_meta(books[0].id, &Meta { title: "T".into(), ..Meta::default() }).unwrap();
        }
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
        commit(&lib).unwrap();
        run(&scratch, "git", &["clone", "-q", "first", "second"]).unwrap();
        for name in DB_FILES.iter().filter(|name| first.join(name).exists()) {
            fs::copy(first.join(name), second.join(name)).unwrap();
        }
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
