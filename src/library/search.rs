//! The search field's language: bare words, `field:value` terms, quotes, `-` or `not` to
//! exclude, and `or` between alternatives.
//!
//! `author:eliot tag:sea` wants both. `rating:>=4` compares. `title:=Walden` wants the whole
//! field, not a part of it. `is:unread`, `is:reading`, `is:want` and `is:finished` ask where a
//! book stands, `added:month` (or `today`, `week`, `year`, `30d`) asks when it came in, and
//! a custom column answers to its own name.

use super::db::{BookRow, Status};

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// Alternatives; a book matches when every term of one of them does.
    any: Vec<Vec<Term>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Term {
    field: Option<String>,
    value: String,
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
        let mut any = vec![Vec::new()];
        let mut negate = false;
        for word in words(input) {
            match word.to_ascii_lowercase().as_str() {
                "or" => {
                    any.push(Vec::new());
                    continue;
                }
                "and" => continue,
                "not" => {
                    negate = true;
                    continue;
                }
                _ => {}
            }
            let (minus, word) = word.strip_prefix('-').filter(|w| !w.is_empty()).map_or((false, word.as_str()), |w| (true, w));
            let (field, value) = match word.split_once(':') {
                Some((field, value)) if !field.is_empty() && !field.contains('"') => (Some(field.to_lowercase()), value),
                _ => (None, word),
            };
            let (exact, value) = value.strip_prefix('=').map_or((false, value), |v| (true, v));
            let value = value.trim_matches('"').to_lowercase();
            if let Some(terms) = any.last_mut() {
                terms.push(Term { field, value, exact, negate: negate || minus });
            }
            negate = false;
        }
        any.retain(|terms| !terms.is_empty());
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
    fn matches(&self, book: &BookRow, cx: &Context) -> bool {
        let text = |field: &str| self.text(field);
        let Some(field) = self.field.as_deref() else {
            let custom = book.custom.values().any(|v| text(v));
            return text(&book.title) || text(&book.author) || text(&book.series) || book.tags.iter().any(|t| text(t)) || custom;
        };
        match field {
            "title" => text(&book.title),
            "author" | "authors" => text(&book.author),
            "series" => text(&book.series),
            "tag" | "tags" => book.tags.iter().any(|t| text(t)),
            "format" => text(&book.format),
            "shelf" => text(book.shelf()),
            "translator" => text(&book.translator),
            "rating" => compare(&self.value, f64::from(book.rating)),
            "is" | "status" => match self.value.as_str() {
                "unread" => book.status != Status::Finished && book.progress == 0.0,
                "reading" => book.status == Status::Reading,
                "want" => book.status == Status::Want,
                "finished" | "read" => book.status == Status::Finished,
                _ => false,
            },
            "added" => since(&self.value).is_some_and(|span| cx.now - book.added <= span),
            name => cx.columns.iter().find(|(_, column)| column == name).is_some_and(|(id, _)| book.custom.get(id).is_some_and(|v| text(v))),
        }
    }

    fn text(&self, field: &str) -> bool {
        let field = field.to_lowercase();
        if self.exact { field == self.value } else { field.contains(&self.value) }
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

fn compare(value: &str, actual: f64) -> bool {
    let (op, number) = ["<=", ">=", "<", ">", "="].iter().find_map(|op| Some((*op, value.strip_prefix(op)?))).unwrap_or(("=", value));
    let Ok(wanted) = number.trim().parse::<f64>() else { return false };
    match op {
        "<=" => actual <= wanted,
        ">=" => actual >= wanted,
        "<" => actual < wanted,
        ">" => actual > wanted,
        _ => actual == wanted,
    }
}

const DAY: i64 = 86_400;

fn since(value: &str) -> Option<i64> {
    match value {
        "today" => Some(DAY),
        "week" => Some(7 * DAY),
        "month" => Some(31 * DAY),
        "year" => Some(366 * DAY),
        days => days.strip_suffix('d')?.parse::<i64>().ok().map(|d| d * DAY),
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
        assert!(hit("author:tolstoy or author:melville"));
        assert!(!hit("author:tolstoy or tag:poetry"));
    }

    #[test]
    fn ratings_status_and_dates() {
        assert!(hit("rating:5") && hit("rating:>=4") && hit("rating:>4") && !hit("rating:<5"));
        assert!(hit("is:unread") && !hit("is:finished"));
        assert!(hit("added:month") && hit("added:10d") && !hit("added:week"));
    }
}
