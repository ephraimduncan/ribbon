//! The search field's language: bare words, `field:value` terms, quotes, `-` or `not` to
//! exclude, and `or` between alternatives.
//!
//! `author:eliot tag:sea` wants both. `rating:>=4` compares. `title:=Walden` wants the whole
//! field, not a part of it. `is:unread`, `is:reading`, `is:want` and `is:finished` ask where a
//! book stands, `added:month` (or `today`, `week`, `year`, `30d`) asks when it came in, and
//! a custom column answers to its own name.

use super::db::{BookRow, Status};
use crate::book::html::{find_ascii_ci, find_byte, find_byte2};

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// Alternatives; a book matches when every term of one of them does.
    any: Vec<Vec<Term>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmp {
    Le,
    Ge,
    Lt,
    Gt,
    Eq,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum StatusAsk {
    Unread,
    Reading,
    Want,
    Finished,
}

#[derive(Clone, Debug, PartialEq)]
enum Field {
    Any,
    Title,
    Author,
    Series,
    Tag,
    Format,
    Shelf,
    Translator,
    Rating(Option<(Cmp, f64)>),
    Status(Option<StatusAsk>),
    Added(Option<i64>),
    Custom(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Term {
    field: Field,
    value: String,
    ascii: bool,
    has_i: bool,
    has_k: bool,
    /// First ASCII byte in a non-ASCII needle other than `'i'`/`'k'`, used to skip non-matching haystacks.
    probe: Option<u8>,
    exact: bool,
    negate: bool,
}

pub struct Context<'a> {
    /// Custom column names, lower case, with their ids.
    pub columns: &'a [(i64, String)],
    /// Seconds since 1970.
    pub now: i64,
}

impl Query {
    pub fn parse(input: &str) -> Query {
        if input.trim().is_empty() {
            return Query { any: Vec::new() };
        }
        let mut any = vec![Vec::new()];
        let mut negate = false;
        for word in words(input) {
            if word.eq_ignore_ascii_case("or") {
                any.push(Vec::new());
                negate = false;
                continue;
            }
            if word.eq_ignore_ascii_case("and") {
                continue;
            }
            if word.eq_ignore_ascii_case("not") {
                negate = !negate;
                continue;
            }
            let (minus, word) = word.strip_prefix('-').filter(|w| !w.is_empty()).map_or((false, word.as_str()), |w| (true, w));
            let (field_name, value) = match word.split_once(':') {
                Some((field, value)) if !field.is_empty() && !field.contains('"') => (Some(field.to_lowercase()), value),
                _ => (None, word),
            };
            let (exact, value) = value.strip_prefix('=').map_or((false, value), |v| (true, v));
            let value = value.trim_matches('"').to_lowercase();
            let ascii = value.is_ascii();
            let has_i = value.as_bytes().contains(&b'i');
            let has_k = value.as_bytes().contains(&b'k');
            let probe = if ascii {
                None
            } else {
                value.as_bytes().iter().copied().find(|&b| b < 0x80 && b != b'i' && b != b'k')
            };
            let field = match field_name.as_deref() {
                None => Field::Any,
                Some("title") => Field::Title,
                Some("author" | "authors") => Field::Author,
                Some("series") => Field::Series,
                Some("tag" | "tags") => Field::Tag,
                Some("format") => Field::Format,
                Some("shelf") => Field::Shelf,
                Some("translator") => Field::Translator,
                Some("rating") => Field::Rating(parse_cmp(&value)),
                Some("is" | "status") => Field::Status(match value.as_str() {
                    "unread" => Some(StatusAsk::Unread),
                    "reading" => Some(StatusAsk::Reading),
                    "want" => Some(StatusAsk::Want),
                    "finished" | "read" => Some(StatusAsk::Finished),
                    _ => None,
                }),
                Some("added") => Field::Added(since(&value)),
                Some(_) => Field::Custom(field_name.unwrap()),
            };
            if let Some(terms) = any.last_mut() {
                terms.push(Term { field, value, ascii, has_i, has_k, probe, exact, negate: negate ^ minus });
            }
            negate = false;
        }
        any.retain(|terms| !terms.is_empty());
        // Evaluate cheap numeric/status checks before string scans in each AND clause.
        for terms in &mut any {
            if terms.len() > 1 {
                terms.sort_by_key(Term::cost);
            }
        }
        Query { any }
    }

    pub fn is_empty(&self) -> bool {
        self.any.is_empty()
    }

    pub fn matches(&self, book: &BookRow, cx: &Context) -> bool {
        self.any.is_empty() || self.any.iter().any(|terms| terms.iter().all(|t| t.matches(book, cx) != t.negate))
    }
}

impl Term {
    fn cost(&self) -> u8 {
        match self.field {
            Field::Rating(_) | Field::Status(_) | Field::Added(_) => 0,
            Field::Format | Field::Shelf => 1,
            Field::Title | Field::Author | Field::Series | Field::Translator => 2,
            Field::Tag | Field::Custom(_) => 3,
            Field::Any => 4,
        }
    }

    fn matches(&self, book: &BookRow, cx: &Context) -> bool {
        match &self.field {
            Field::Any => {
                self.text(&book.title)
                    || self.text(&book.author)
                    || self.text(&book.series)
                    || book.tags.iter().any(|t| self.text(t))
                    || book.custom.values().any(|v| self.text(v))
            }
            Field::Title => self.text(&book.title),
            Field::Author => self.text(&book.author),
            Field::Series => self.text(&book.series),
            Field::Tag => book.tags.iter().any(|t| self.text(t)),
            Field::Format => self.text(&book.format),
            Field::Shelf => self.text(book.shelf()),
            Field::Translator => self.text(&book.translator),
            Field::Rating(cmp) => cmp.is_some_and(|(op, wanted)| {
                let actual = f64::from(book.rating);
                match op {
                    Cmp::Le => actual <= wanted,
                    Cmp::Ge => actual >= wanted,
                    Cmp::Lt => actual < wanted,
                    Cmp::Gt => actual > wanted,
                    Cmp::Eq => actual == wanted,
                }
            }),
            Field::Status(ask) => match ask {
                Some(StatusAsk::Unread) => book.status != Status::Finished && book.progress == 0.0,
                Some(StatusAsk::Reading) => book.status == Status::Reading,
                Some(StatusAsk::Want) => book.status == Status::Want,
                Some(StatusAsk::Finished) => book.status == Status::Finished,
                None => false,
            },
            Field::Added(span) => span.is_some_and(|span| cx.now.saturating_sub(book.added) <= span),
            Field::Custom(name) => cx.columns.iter().find(|(_, column)| column == name).is_some_and(|(id, _)| book.custom.get(id).is_some_and(|v| self.text(v))),
        }
    }

    fn text(&self, field: &str) -> bool {
        if self.exact {
            if self.ascii {
                if field.len() == self.value.len() && field.as_bytes().eq_ignore_ascii_case(self.value.as_bytes()) {
                    return true;
                }
                if !has_special_ascii_lower(field.as_bytes(), self.has_i, self.has_k) {
                    return false;
                }
            } else if field.is_ascii() {
                return false;
            }
            field.to_lowercase() == self.value
        } else {
            contains_ci_prepared(field, &self.value, self.ascii, self.has_i, self.has_k, self.probe)
        }
    }
}

/// Only two non-ASCII code points in all of Unicode produce an ASCII byte under `.to_lowercase()`:
/// `'İ'` (U+0130, `C4 B0` -> `"i\u{307}"`) and `'K'` (U+212A, `E2 84 AA` -> `"k"`).
#[inline]
pub(crate) fn has_special_ascii_lower(hay: &[u8], has_i: bool, has_k: bool) -> bool {
    if has_i {
        let mut pos = 1;
        while pos < hay.len() {
            let Some(rel) = find_byte(&hay[pos..], 0xB0) else { break };
            let at = pos + rel;
            if hay[at - 1] == 0xC4 {
                return true;
            }
            pos = at + 1;
        }
    }
    if has_k {
        let mut pos = 2;
        while pos < hay.len() {
            let Some(rel) = find_byte(&hay[pos..], 0xAA) else { break };
            let at = pos + rel;
            if hay[at - 2] == 0xE2 && hay[at - 1] == 0x84 {
                return true;
            }
            pos = at + 1;
        }
    }
    false
}

/// Zero-allocation check whether `tail` lowered char-by-char starts with `needle` (already lowercase).
#[inline]
fn starts_with_ci_unicode(tail: &str, needle: &str) -> bool {
    let tb = tail.as_bytes();
    let nb = needle.as_bytes();
    let mut i = 0;
    let lim = tb.len().min(nb.len());
    while i < lim && tb[i] < 0x80 && nb[i] < 0x80 {
        if tb[i].to_ascii_lowercase() != nb[i] {
            return false;
        }
        i += 1;
    }
    if i == nb.len() {
        return true;
    }
    let mut h_chars = tail[i..].chars().flat_map(char::to_lowercase);
    for nc in needle[i..].chars() {
        match h_chars.next() {
            Some(hc) if hc == nc => {}
            _ => return false,
        }
    }
    true
}

#[inline]
fn contains_ci_prepared(haystack: &str, needle: &str, needle_ascii: bool, has_i: bool, has_k: bool, probe: Option<u8>) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    if needle_ascii {
        if find_ascii_ci(h, needle.as_bytes()).is_some() {
            return true;
        }
        if !has_special_ascii_lower(h, has_i, has_k) {
            return false;
        }
        return haystack.to_lowercase().contains(needle);
    }
    if haystack.is_ascii() {
        return false;
    }
    if let Some(p) = probe
        && find_byte2(h, p, p.to_ascii_uppercase()).is_none()
    {
        return false;
    }
    // Greek final sigma (`Σ` -> `ς` at word end) is context-sensitive; fall back only if `Σ` (`CE A3`) is present.
    if find_byte(h, 0xCE).is_some() && haystack.contains('Σ') {
        return haystack.to_lowercase().contains(needle);
    }
    let nb = needle.as_bytes();
    let first = nb[0];
    if first < 0x80 && first != b'i' && first != b'k' {
        let hi = first.to_ascii_uppercase();
        let mut pos = 0;
        while pos < h.len() {
            let Some(rel) = find_byte2(&h[pos..], first, hi) else { return false };
            pos += rel;
            if starts_with_ci_unicode(&haystack[pos..], needle) {
                return true;
            }
            pos += 1;
        }
        return false;
    }
    if first >= 0x80 {
        // Non-ASCII first char can only match a non-ASCII char in `haystack`.
        for (pos, ch) in haystack.char_indices() {
            if !ch.is_ascii() && starts_with_ci_unicode(&haystack[pos..], needle) {
                return true;
            }
        }
        return false;
    }
    haystack.to_lowercase().contains(needle)
}

/// Case-insensitive substring check where `needle` is already lowercased.
/// Zero allocations for ASCII needles on any UTF-8 text (including smart quotes and dashes)
/// unless `İ`/`K` appears, and fast-rejects non-matching Unicode haystacks too.
pub fn contains_ci(haystack: &str, needle: &str, needle_ascii: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle_ascii {
        let n = needle.as_bytes();
        let has_i = n.contains(&b'i');
        let has_k = n.contains(&b'k');
        contains_ci_prepared(haystack, needle, true, has_i, has_k, None)
    } else {
        let probe = needle.as_bytes().iter().copied().find(|&b| b < 0x80 && b != b'i' && b != b'k');
        contains_ci_prepared(haystack, needle, false, false, false, probe)
    }
}

/// Splits on spaces, keeping a quoted run (with any `field:` before it) as one word.
fn words(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn parse_cmp(value: &str) -> Option<(Cmp, f64)> {
    let (op, number) = if let Some(rest) = value.strip_prefix("<=") {
        (Cmp::Le, rest)
    } else if let Some(rest) = value.strip_prefix(">=") {
        (Cmp::Ge, rest)
    } else if let Some(rest) = value.strip_prefix('<') {
        (Cmp::Lt, rest)
    } else if let Some(rest) = value.strip_prefix('>') {
        (Cmp::Gt, rest)
    } else if let Some(rest) = value.strip_prefix('=') {
        (Cmp::Eq, rest)
    } else {
        (Cmp::Eq, value)
    };
    Some((op, number.trim().parse::<f64>().ok()?))
}

const DAY: i64 = 86_400;

fn since(value: &str) -> Option<i64> {
    match value {
        "today" => Some(DAY),
        "week" => Some(7 * DAY),
        "month" => Some(31 * DAY),
        "year" => Some(366 * DAY),
        days => days.strip_suffix('d')?.parse::<i64>().ok().and_then(|d| d.checked_mul(DAY)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book() -> BookRow {
        BookRow {
            title: "Moby-Dick".into(),
            author: "Herman Melville".into(),
            series: "Epic Cycle".into(),
            tags: vec!["sea".into(), "classics".into()],
            rating: 5,
            format: "epub".into(),
            path: "Sea stories/Moby-Dick, Herman Melville.epub".into(),
            added: 1_000_000,
            custom: [(7, "Standard Ebooks".to_string())].into(),
            ..BookRow::default()
        }
    }

    fn hit(query: &str) -> bool {
        let columns = [(7, "source".to_string())];
        Query::parse(query).matches(&book(), &Context { columns: &columns, now: 1_000_000 + 10 * DAY })
    }

    #[test]
    fn bare_words_search_every_text_field() {
        assert!(hit("melville"));
        assert!(hit("moby sea"));
        assert!(hit("standard"));
        assert!(!hit("moby tolstoy"));
        assert!(hit(""));
    }

    #[test]
    fn fields_quotes_and_exact_values() {
        assert!(hit("author:melville tag:sea"));
        assert!(hit(r#"author:"herman mel""#));
        assert!(!hit("tag:=se"));
        assert!(hit("tag:=sea"));
        assert!(hit("shelf:sea format:epub"));
        assert!(hit(r#"source:"standard ebooks""#));
        assert!(!hit("source:gutenberg"));
    }

    #[test]
    fn negation_and_alternatives() {
        assert!(!hit("-tag:sea"));
        assert!(hit("not tag:poetry"));
        assert!(hit("not not tag:sea"));
        assert!(hit("not -tag:sea"));
        assert!(hit("not or tag:sea"));
        assert!(hit("author:tolstoy or author:melville"));
        assert!(!hit("author:tolstoy or tag:poetry"));
    }

    #[test]
    fn ratings_status_and_dates() {
        assert!(hit("rating:5") && hit("rating:>=4") && hit("rating:>4") && !hit("rating:<5"));
        assert!(hit("is:unread") && !hit("is:finished"));
        assert!(hit("added:month") && hit("added:10d") && !hit("added:week"));
        assert!(!hit("added:106751991167301d"));
    }

    #[test]
    fn case_insensitive_contains_handles_ascii_and_unicode() {
        assert!(contains_ci("Herman Melville", "melville", true));
        assert!(contains_ci("Moby-Dick", "", true));
        assert!(!contains_ci("short", "longer than haystack", true));
        assert!(contains_ci("aaab", "aab", true));
        assert!(contains_ci("Charlotte Brontë", "brontë", false));
        assert!(contains_ci("CHARLOTTE BRONTË", "brontë", false));
        assert!(!contains_ci("Herman Melville", "brontë", false));
        assert!(contains_ci("Über", "über", false));
        assert!(contains_ci("ÜBER", "über", false));
        assert!(contains_ci("İstanbul", "i", true));
        assert!(contains_ci("Kelvin", "k", true));
        assert!(contains_ci("ΟΔΥΣΣΕΥΣ", "οδυσσευς", false));
        assert!(contains_ci("“Call me Ishmael”—he said.", "ishmael", true));
        // Exercise 8-byte SWAR boundary offsets for short and long needles.
        for pad in 0..20 {
            let hay = format!("{}AbCdEfGh{}", "x".repeat(pad), "y".repeat(20 - pad));
            assert!(contains_ci(&hay, "abcdefgh", true), "pad={pad}");
            assert!(contains_ci(&hay, "ef", true), "pad={pad}");
            assert!(!contains_ci(&hay, "abcdefgz", true), "pad={pad}");
        }
    }
}
