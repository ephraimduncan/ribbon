use super::db::{BookRow, Status};
use crate::book::html::{find_ascii_ci, find_byte};
use icu_normalizer::DecomposingNormalizerBorrowed;

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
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
    exact: bool,
    negate: bool,
}

pub struct Context<'a> {
    pub columns: &'a [(i64, String)],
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
                Some((field, value)) if !field.is_empty() && !field.contains('"') => (Some(fold(field)), value),
                _ => (None, word),
            };
            let (exact, value) = value.strip_prefix('=').map_or((false, value), |v| (true, v));
            let value = fold(value.trim_matches('"'));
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
                terms.push(Term { field, value, exact, negate: negate ^ minus });
            }
            negate = false;
        }
        any.retain(|terms| !terms.is_empty());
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
        if self.exact { fold(field) == self.value } else { contains_ci(field, &self.value) }
    }
}

/// The form of a text that each search compares: `’` finds `'`, and `e` finds `ë`.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_char(c, &mut out);
    }
    out
}

/// Adds the folded form of one character, which can be longer or shorter than the character, or empty.
pub fn fold_char(c: char, out: &mut String) {
    const PARTS: DecomposingNormalizerBorrowed = DecomposingNormalizerBorrowed::new_nfd();
    match c {
        '‘' | '’' | 'ʼ' => out.push('\''),
        '“' | '”' | '„' => out.push('"'),
        c if c.is_whitespace() => out.push(' '),
        c if c.is_ascii() => out.push(c.to_ascii_lowercase()),
        c => out.extend(PARTS.normalize_iter(c.to_lowercase()).filter(|c| !matches!(c, '\u{300}'..='\u{36f}')).map(|c| if c == 'ς' { 'σ' } else { c })),
    }
}

/// The name of a custom column in a query: "Lent to" is `lent-to`.
pub fn column_name(name: &str) -> String {
    fold(name).replace(' ', "-")
}

/// Looks for a folded needle.
pub fn contains_ci(haystack: &str, needle: &str) -> bool {
    find_ascii_ci(haystack.as_bytes(), needle.as_bytes()).is_some() || fold(haystack).contains(needle)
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
        finds(&book(), query)
    }

    fn finds(book: &BookRow, query: &str) -> bool {
        let columns = [(7, "source".to_string())];
        Query::parse(query).matches(book, &Context { columns: &columns, now: 1_000_000 + 10 * DAY })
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
    fn accents_and_apostrophes_find_their_plain_forms() {
        for author in ["Charlotte Brontë O’Neill", "Charlotte Bronte\u{308} O'Neill"] {
            let book = BookRow { author: author.into(), ..BookRow::default() };
            for query in ["bronte", "author:Brontë", "author:bronte\u{308}", "o'neill", "author:o’neill", "author:=\"charlotte bronte o'neill\""] {
                assert!(finds(&book, query), "{author}: {query}");
            }
            assert!(!finds(&book, "-author:bronte"));
        }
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
        assert!(contains_ci("Herman Melville", "melville"));
        assert!(contains_ci("Moby-Dick", ""));
        assert!(!contains_ci("short", "longer than haystack"));
        assert!(contains_ci("aaab", "aab"));
        assert!(contains_ci("CHARLOTTE BRONTË", &fold("brontë")));
        assert!(!contains_ci("Herman Melville", &fold("brontë")));
        assert!(contains_ci("Über", &fold("über")));
        assert!(contains_ci("İstanbul", "i"));
        assert!(contains_ci("Kelvin", "k"));
        assert!(contains_ci("ΟΔΥΣΣΕΥΣ", &fold("οδυσσευς")));
        assert!(contains_ci("“Call me Ishmael”—he said.", "\"call me ishmael\""));
        assert!(contains_ci("Two\nlines", "two lines"));
        for pad in 0..20 {
            let hay = format!("{}AbCdEfGh{}", "x".repeat(pad), "y".repeat(20 - pad));
            assert!(contains_ci(&hay, "abcdefgh"), "pad={pad}");
            assert!(contains_ci(&hay, "ef"), "pad={pad}");
            assert!(!contains_ci(&hay, "abcdefgz"), "pad={pad}");
        }
    }
}
