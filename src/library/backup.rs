use super::{DB_NAME, Library};
use crate::hash::{FastMap, FastSet};
use rusqlite::ErrorCode;
use rusqlite::types::{ToSqlOutput, Value as Sql, ValueRef};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::process::Command;

pub const RECORDS: &str = "library.json";
const COVERS: &str = ".ribbon/covers";
const ABOUT_BOOKS: [&str; 4] = ["books", "columns", "tags", "cells"];
const ABOUT_A_BOOK: [&str; 8] = ["path", "title", "author", "series", "series_index", "description", "published", "translator"];
/// GitHub takes no file larger than 100 MB.
const LARGEST: u64 = 95_000_000;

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
    format!("{}.jpg", book.replace('%', "%25").replace('/', "%2F"))
}

fn legacy_cover_file(book: &str) -> String {
    format!("{}.jpg", book.replace('/', "__"))
}

fn escape_exclude(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('/');
    for c in path.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']' | '#' | '!') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\n');
    out
}

pub fn export(lib: &Library) -> Result<(), String> {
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
    let settings = read_table(lib, "SELECT key, value FROM settings ORDER BY key", &[], false)?;

    let read_child = |table: &str| -> Result<Table, String> {
        let mut t = read_table(lib, &format!("SELECT * FROM {table}"), &["id"], true)?;
        t.sort_by_resolved(&paths, &column_names);
        Ok(t)
    };

    let bookmarks = read_child("bookmarks")?;
    let cells = read_child("cells")?;
    let highlights = read_child("highlights")?;
    let reading = read_child("reading")?;
    let tags = read_child("tags")?;

    let mut out = Vec::with_capacity(64 * 1024);
    out.extend_from_slice(b"{\n");
    bookmarks.write_json(&mut out, "bookmarks", &paths, &column_names, true);
    books.write_json(&mut out, "books", &paths, &column_names, true);
    cells.write_json(&mut out, "cells", &paths, &column_names, true);
    out.extend_from_slice(b"  \"columns\": [");
    if !ordered_columns.is_empty() {
        out.push(b'\n');
        for (i, name) in ordered_columns.iter().enumerate() {
            if i > 0 {
                out.extend_from_slice(b",\n");
            }
            out.extend_from_slice(b"    ");
            write_json_str(&mut out, name);
        }
        out.extend_from_slice(b"\n  ],\n");
    } else {
        out.extend_from_slice(b"],\n");
    }
    highlights.write_json(&mut out, "highlights", &paths, &column_names, true);
    reading.write_json(&mut out, "reading", &paths, &column_names, true);
    searches.write_json(&mut out, "searches", &paths, &column_names, true);
    settings.write_json(&mut out, "settings", &paths, &column_names, true);
    tags.write_json(&mut out, "tags", &paths, &column_names, false);
    out.extend_from_slice(b"}\n");
    write_if_changed(&lib.root.join(RECORDS), &out)?;

    let folder = lib.root.join(COVERS);
    fs::create_dir_all(&folder).map_err(fail)?;
    let mut kept = FastSet::default();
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

/// Whether the folder has the records of a backup that the database did not take in.
pub fn waits(lib: &Library) -> Result<bool, String> {
    Ok(lib.root.join(RECORDS).exists() && lib.db.is_empty().map_err(fail)?)
}

/// Fills the empty database of a backup, and gives back what is wrong with the records. The library then has only what its books tell.
pub fn fill(lib: &Library, now: i64) -> Result<Option<String>, String> {
    let trouble = import(lib, now)?;
    if trouble.is_some() {
        let whole = lib.db.conn.unchecked_transaction().map_err(fail)?;
        lib.sync(now)?;
        whole.commit().map_err(fail)?;
    }
    Ok(trouble)
}

/// The path and the size of each book whose cover and fields are all in the backup.
fn described<'a>(records: &'a ImportRecords, covers: &FastSet<String>) -> FastMap<&'a str, u64> {
    let whole = |book: &&ImportRow| ABOUT_A_BOOK.iter().chain(&["format", "size", "words"]).all(|field| book.get(field).is_some());
    let sized = |book: &'a ImportRow| {
        let (Some(path), Some(Sql::Integer(size))) = (book.get_str("path"), book.get("size")) else { return None };
        covers.contains(&cover_file(path)).then_some((path, *size as u64))
    };
    records.books.iter().filter(whole).filter_map(sized).collect()
}

/// Puts the books and the records in the database, or gives back what is wrong with the records.
/// It is one transaction. After a stop in the middle the database is still empty, so the next opening does it again.
fn import(lib: &Library, now: i64) -> Result<Option<String>, String> {
    let text = fs::read_to_string(lib.root.join(RECORDS)).map_err(fail);
    let records: ImportRecords = match text.and_then(|text| serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))) {
        Ok(records) => records,
        Err(why) => return Ok(Some(why)),
    };
    let conn = &lib.db.conn;
    let known = |table: &str| -> rusqlite::Result<BTreeSet<String>> {
        conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?.query_map([], |row| row.get(0))?.collect()
    };
    let covers_dir = lib.root.join(COVERS);
    let cover_files: FastSet<String> = fs::read_dir(&covers_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let has_legacy_covers = cover_files.iter().any(|f| f.contains("__"));
    let write = || -> rusqlite::Result<()> {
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
            for setting in &records.settings {
                stmt.execute([setting.get_ref("key"), setting.get_ref("value")])?;
            }
        }
        let column_ids: FastMap<String, i64> = conn
            .prepare_cached("SELECT name, id FROM columns")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let existing_books: FastMap<String, i64> = conn
            .prepare_cached("SELECT path, id FROM books")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let fields = known("books")?;
        let mut ids: FastMap<&str, i64> = FastMap::with_capacity_and_hasher(records.books.len(), Default::default());
        let mut key_buf: Vec<&str> = Vec::with_capacity(32);
        let mut last_book_keys: Vec<String> = Vec::new();
        let mut last_book_cover = false;
        let mut last_book_sql = String::new();
        let mut book_stmt: Option<rusqlite::Statement<'_>> = None;
        let mut val_buf: Vec<ToSqlOutput<'_>> = Vec::with_capacity(32);
        for book in &records.books {
            let Some(path) = book.get_str("path") else { continue };
            let Some(&id) = existing_books.get(path) else { continue };
            key_buf.clear();
            val_buf.clear();
            for (field, value) in &book.0 {
                let fname = field.as_ref();
                if !matches!(fname, "id" | "path" | "cover") && fields.contains(fname) {
                    key_buf.push(fname);
                    val_buf.push(sql_ref(value));
                }
            }
            let cover_bytes = if !cover_files.is_empty() {
                let primary = cover_file(path);
                if cover_files.contains(&primary) {
                    fs::read(covers_dir.join(primary)).ok()
                } else if has_legacy_covers {
                    let legacy = legacy_cover_file(path);
                    if cover_files.contains(&legacy) {
                        fs::read(covers_dir.join(legacy)).ok()
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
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
            ids.insert(path, id);
        }
        drop(book_stmt);
        let all_books_replaced = ids.len() == existing_books.len();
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
            if all_books_replaced {
                conn.execute(&format!("DELETE FROM {table}"), [])?;
            } else {
                let mut del = conn.prepare(&format!("DELETE FROM {table} WHERE book = ?1"))?;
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
        Ok(())
    };
    let whole = conn.unchecked_transaction().map_err(fail)?;
    lib.sync_described(&described(&records, &cover_files), now)?;
    match write() {
        Ok(()) => whole.commit().map(|()| None).map_err(fail),
        Err(e) => {
            let why = format!("Could not read {RECORDS}: {e}");
            // Any other error is not about the records, and the user can try again.
            if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation) { Ok(Some(why)) } else { Err(why) }
        }
    }
}

fn run(root: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(program);
    // CREATE_NO_WINDOW: without it, each command shows a console window on Windows.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let done = command.args(args).current_dir(root).output().map_err(|e| format!("Could not run {program}: {e}"))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    Err(format!("{program} {}: {}", args[0], said.lines().last().unwrap_or("it failed").trim()))
}

pub fn is_on(root: &Path) -> bool {
    root.join(".git").exists() && run(root, "git", &["remote", "get-url", "origin"]).is_ok()
}

fn commit(lib: &Library) -> Result<bool, String> {
    let root = &lib.root;
    export(lib)?;
    let large = lib.files().into_iter().filter(|file| fs::metadata(file).is_ok_and(|about| about.len() > LARGEST)).map(|file| escape_exclude(&lib.relative(&file)));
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

pub fn last(root: &Path) -> Option<i64> {
    fs::read_to_string(root.join(LAST)).ok()?.trim().parse().ok()
}

pub fn save(lib: &Library, now: i64) -> Result<(), String> {
    commit(lib)?;
    run(&lib.root, "git", &["push", "-q", "origin", "HEAD"])?;
    write_if_changed(&lib.root.join(LAST), now.to_string().as_bytes())
}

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
        Err(why) if why.contains("already exists") => {
            let address = run(root, "gh", &["repo", "view", name, "--json", "sshUrl", "--jq", ".sshUrl"])?;
            run(root, "git", &["remote", "add", "origin", address.trim()])?;
            if run(root, "git", &["push", "-q", "-u", "origin", "HEAD"]).is_err() {
                let _ = run(root, "git", &["remote", "remove", "origin"]);
                return Err(format!("GitHub has a repository called {name} with other things in it. Choose another name."));
            }
        }
        made => drop(made?),
    }
    write_if_changed(&root.join(LAST), now.to_string().as_bytes())
}

pub fn restore(repository: &str, into: &Path, books_only: bool) -> Result<(), String> {
    let parent = into.parent().ok_or("The library needs a folder to go in.")?;
    fs::create_dir_all(parent).map_err(fail)?;
    run(parent, "gh", &["repo", "clone", repository, &into.to_string_lossy()])?;
    if books_only {
        only_books(into).inspect_err(|_| drop(fs::remove_dir_all(into)))?;
    }
    Ok(())
}

fn only_books(root: &Path) -> Result<(), String> {
    fs::remove_dir_all(root.join(".git")).map_err(fail)?;
    let file = root.join(RECORDS);
    let Ok(text) = fs::read_to_string(&file) else { return Ok(()) };
    let mut records: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&text).map_err(|e| format!("{RECORDS}: {e}"))?;
    records.retain(|part, _| ABOUT_BOOKS.contains(&part.as_str()));
    for book in records.get_mut("books").and_then(serde_json::Value::as_array_mut).into_iter().flatten() {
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
    use crate::library::db::{Bookmark, Highlight, Place, Read, Status};
    use serde_json::{Value, json};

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
        fs::write(first.join(".gitignore"), format!("{DB_NAME}*\n")).unwrap();
        assert_eq!(last(&first), None);
        save(&lib, 40).unwrap();
        assert_eq!(last(&first), Some(40));
        assert!(!commit(&lib).unwrap(), "nothing changed, so there is nothing to commit");

        run(&scratch, "git", &["clone", "-q", &remote.to_string_lossy(), "second"]).unwrap();
        assert!(!second.join(DB_NAME).exists());
        let copy = Library::open(&second).unwrap();
        assert_eq!(fill(&copy, 30).unwrap(), None);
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
        assert_eq!(import(&lib, 10).unwrap(), None);
        let b = lib.db.books().unwrap().into_iter().find(|b| b.path == "A/B.fb2").unwrap();
        assert_eq!(b.tags, ["sea"]);
        let _ = fs::remove_dir_all(&scratch);
    }

    /// Two books with covers, with all that a reader adds to them, and their backup in the folder.
    fn backed_up(name: &str) -> (Library, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("ribbon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let lib = Library::open(&root).unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(200, 300, |x, y| image::Rgb([(x * y) as u8, (x ^ y) as u8, (x * 7 + y * 13) as u8])).write_to(&mut cover, image::ImageFormat::Jpeg).unwrap();
        let cover = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, cover.into_inner());
        for file in ["heart.fb2", "lord.fb2"] {
            let with_cover = BOOK.replace("</title-info>", "<coverpage><image l:href=\"#c\"/></coverpage></title-info>").replace("</FictionBook>", &format!("<binary id=\"c\" content-type=\"image/jpeg\">{cover}</binary></FictionBook>"));
            fs::write(root.join(file), with_cover).unwrap();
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
        (lib, root)
    }

    fn without_database(lib: Library) -> Library {
        let root = lib.root.clone();
        drop(lib);
        fs::remove_file(root.join(DB_NAME)).unwrap();
        Library::open(&root).unwrap()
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
        let (lib, root) = backed_up("same-rows");
        let before = rows(&lib);
        let copy = without_database(lib);
        assert_eq!(fill(&copy, 30).unwrap(), None);
        assert!(rows(&copy) == before);

        // What a backup does not tell comes from the book.
        fs::remove_file(root.join(COVERS).join("heart.fb2.jpg")).unwrap();
        let mut records: Value = serde_json::from_str(&fs::read_to_string(root.join(RECORDS)).unwrap()).unwrap();
        records["books"][1].as_object_mut().unwrap().remove("words");
        fs::write(root.join(RECORDS), records.to_string()).unwrap();
        let copy = without_database(copy);
        assert_eq!(fill(&copy, 30).unwrap(), None);
        assert!(rows(&copy) == before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restore_that_stopped_is_whole_after_the_next_opening() {
        let (lib, root) = backed_up("stopped");
        let before = rows(&lib);
        let copy = without_database(lib);
        for pages in (1..).step_by(4) {
            // A full disk stops the work a little later each time.
            let used: i64 = copy.db.conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
            copy.db.conn.query_row(&format!("PRAGMA max_page_count = {}", used + pages), [], |_| Ok(())).unwrap();
            assert!(waits(&copy).unwrap());
            if fill(&copy, 30).is_ok() {
                assert!(pages > 1);
                break;
            }
            assert!(copy.db.books().unwrap().is_empty());
        }
        assert!(!waits(&copy).unwrap());
        assert!(rows(&copy) == before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn broken_records_leave_the_books_of_the_folder() {
        let (lib, root) = backed_up("broken-records");
        let mut records: Value = serde_json::from_str(&fs::read_to_string(root.join(RECORDS)).unwrap()).unwrap();
        records["books"][1]["title"] = Value::Null;
        fs::write(root.join(RECORDS), records.to_string()).unwrap();
        let copy = without_database(lib);
        assert!(fill(&copy, 30).unwrap().is_some_and(|why| why.starts_with("Could not read library.json")));
        let books = copy.db.books().unwrap();
        assert_eq!(books.len(), 2);
        assert!(books.iter().all(|b| b.title == "Heart of Darkness" && b.has_cover && b.words.is_some()));
        assert!(!waits(&copy).unwrap());
        let _ = fs::remove_dir_all(&root);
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
        assert_eq!(fill(&copy, 30).unwrap(), None);
        let books = copy.db.books().unwrap();
        assert_eq!((books[0].title.as_str(), books[0].tags.as_slice(), books[0].has_cover), ("Heart of Darkness (1899)", ["sea".to_string()].as_slice(), true));
        assert_eq!((books[0].status, books[0].rating, books[0].added), (Status::None, 0, 30));
        assert!(copy.db.highlights(None).unwrap().is_empty());
        assert!(copy.db.reading().unwrap().is_empty());
        assert_eq!(copy.db.setting("layout"), None);
        let _ = fs::remove_dir_all(&scratch);
    }
}
