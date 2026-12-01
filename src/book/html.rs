//! A lenient reader for the markup inside ebooks: XHTML chapters, old Mobipocket HTML, OPF and
//! NCX files, and FictionBook XML. Books in the wild are often malformed, so nothing here fails.

use std::collections::HashMap;
use std::ops::Range;

pub enum Token<'a> {
    Tag(Tag<'a>),
    Text(&'a str),
}

pub struct Tag<'a> {
    pub name: String,
    pub close: bool,
    pub empty: bool,
    /// Byte offset of the tag's `<` in the source.
    pub at: usize,
    attrs: &'a str,
}

impl Tag<'_> {
    pub fn attr(&self, name: &str) -> Option<String> {
        let mut rest = self.attrs;
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
            if rest.is_empty() {
                return None;
            }
            let end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
            let (key, after) = rest.split_at(end);
            let after = after.trim_start();
            let Some(after) = after.strip_prefix('=') else {
                rest = after;
                continue;
            };
            let after = after.trim_start();
            let (value, tail) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let body = &after[1..];
                    let close = body.find(q).unwrap_or(body.len());
                    (&body[..close], body.get(close + 1..).unwrap_or(""))
                }
                _ => {
                    let close = after.find(char::is_whitespace).unwrap_or(after.len());
                    after.split_at(close)
                }
            };
            if key.eq_ignore_ascii_case(name) {
                return Some(html_escape::decode_html_entities(value).into_owned());
            }
            rest = tail;
        }
    }
}

pub struct Tokens<'a> {
    src: &'a str,
    at: usize,
}

pub fn tokens(src: &str) -> Tokens<'_> {
    Tokens { src, at: 0 }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let rest = &self.src[self.at..];
            if rest.is_empty() {
                return None;
            }
            if !rest.starts_with('<') || !starts_markup(rest) {
                let first = rest.chars().next().map_or(1, char::len_utf8);
                let end = rest[first..].find('<').map_or(rest.len(), |i| i + first);
                self.at += end;
                return Some(Token::Text(&rest[..end]));
            }
            if let Some(body) = rest.strip_prefix("<![CDATA[") {
                let end = body.find("]]>").unwrap_or(body.len());
                self.at += (9 + end + 3).min(rest.len());
                return Some(Token::Text(&body[..end]));
            }
            if rest.starts_with("<!--") {
                self.at += rest.find("-->").map_or(rest.len(), |i| i + 3);
                continue;
            }
            let at = self.at;
            let end = tag_end(rest);
            self.at += end;
            if rest.starts_with("<!") || rest.starts_with("<?") {
                continue;
            }
            let inner = rest[1..end].trim_end_matches('>');
            let close = inner.starts_with('/');
            let inner = inner.trim_start_matches('/');
            let name_end = inner.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(inner.len());
            let name = inner[..name_end].to_ascii_lowercase();
            if !close && matches!(name.as_str(), "script" | "style") {
                let lower = self.src[self.at..].to_ascii_lowercase();
                let skip = lower.find(&format!("</{name}")).unwrap_or(lower.len());
                self.at += skip;
            }
            let attrs = &inner[name_end..];
            return Some(Token::Tag(Tag { name, close, empty: attrs.trim_end().ends_with('/'), at, attrs }));
        }
    }
}

fn starts_markup(rest: &str) -> bool {
    matches!(rest.as_bytes().get(1), Some(b) if b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
}

/// The length of the tag at the start of `rest`, its `>` included. A `>` inside a quoted
/// attribute does not end the tag.
fn tag_end(rest: &str) -> usize {
    let mut quote = None;
    for (i, c) in rest.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return i + 1,
            _ => {}
        }
    }
    rest.len()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Heading(u8),
    Para,
    Quote,
    /// A break between scenes: a rule or an empty line in the source.
    Break,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub italic: bool,
    pub bold: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
    pub marks: Vec<Mark>,
}

#[derive(Default)]
pub struct Parsed {
    pub blocks: Vec<Block>,
    /// Element ids, each with the block it sits in or before.
    pub anchors: HashMap<String, usize>,
    /// Where each block starts in the source, in bytes.
    pub starts: Vec<usize>,
    pub title: Option<String>,
}

/// Turns markup into the blocks a reader lays out. `rename` maps a format's own tag names to
/// HTML ones first (FictionBook's `emphasis` to `i`); return the name unchanged otherwise.
pub fn blocks_with(src: &str, rename: impl Fn(&str) -> &str) -> Parsed {
    let mut b = Builder::default();
    for token in tokens(src) {
        match token {
            Token::Text(text) => b.text(text),
            Token::Tag(tag) => {
                let name = rename(&tag.name).to_string();
                b.tag(&name, &tag);
            }
        }
    }
    b.flush();
    b.out
}

pub fn blocks(src: &str) -> Parsed {
    blocks_with(src, |name| name)
}

#[derive(Default)]
struct Builder {
    out: Parsed,
    text: String,
    marks: Vec<Mark>,
    kind: Option<Kind>,
    start: usize,
    italic: u32,
    bold: u32,
    quote: u32,
    /// Depth inside elements whose text is not book text.
    skip: u32,
    in_title: bool,
    waiting: Vec<String>,
}

impl Builder {
    fn tag(&mut self, name: &str, tag: &Tag) {
        if let Some(id) = tag.attr("id").or_else(|| if name == "a" { tag.attr("name") } else { None }) {
            self.waiting.push(id);
        }
        let open = !tag.close;
        match name {
            "head" | "svg" | "math" | "guide" | "figcaption" => self.nest(open && !tag.empty, tag.close),
            "title" => self.in_title = open,
            "i" | "em" | "cite" | "dfn" | "var" => self.style(open, tag.empty, true),
            "b" | "strong" => self.style(open, tag.empty, false),
            "br" => self.push_raw('\n'),
            "hr" | "mbp:pagebreak" => {
                self.flush();
                if name == "hr" && self.skip == 0 {
                    self.start = tag.at;
                    self.kind = Some(Kind::Break);
                    self.emit();
                }
            }
            "blockquote" => {
                self.flush();
                self.quote = if open { self.quote + 1 } else { self.quote.saturating_sub(1) };
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                if open {
                    self.start = tag.at;
                    self.kind = Some(Kind::Heading(name.as_bytes()[1] - b'0'));
                }
            }
            "p" | "div" | "li" | "td" | "th" | "tr" | "dt" | "dd" | "pre" | "section" | "article" | "body" | "html" | "ul" | "ol"
            | "table" | "header" | "footer" | "aside" | "figure" | "center" => {
                self.flush();
                if open {
                    self.start = tag.at;
                }
            }
            _ => {}
        }
    }

    fn nest(&mut self, open: bool, close: bool) {
        self.flush();
        if open {
            self.skip += 1;
        } else if close {
            self.skip = self.skip.saturating_sub(1);
        }
    }

    fn style(&mut self, open: bool, empty: bool, italic: bool) {
        if empty {
            return;
        }
        self.close_mark();
        let depth = if italic { &mut self.italic } else { &mut self.bold };
        *depth = if open { *depth + 1 } else { depth.saturating_sub(1) };
        self.open_mark();
    }

    fn open_mark(&mut self) {
        if self.italic > 0 || self.bold > 0 {
            let at = self.text.len();
            self.marks.push(Mark { range: at..at, italic: self.italic > 0, bold: self.bold > 0 });
        }
    }

    fn close_mark(&mut self) {
        let at = self.text.len();
        if let Some(mark) = self.marks.last_mut().filter(|m| m.range.end == m.range.start) {
            mark.range.end = at;
        }
        self.marks.retain(|m| m.range.start < m.range.end);
    }

    fn text(&mut self, raw: &str) {
        if self.in_title {
            let title = html_escape::decode_html_entities(raw).trim().to_string();
            if !title.is_empty() {
                self.out.title = Some(title);
            }
            return;
        }
        if self.skip > 0 {
            return;
        }
        for c in html_escape::decode_html_entities(raw).chars() {
            if c.is_whitespace() && c != '\u{a0}' {
                if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                    self.text.push(' ');
                }
            } else {
                self.push_raw(c);
            }
        }
    }

    fn push_raw(&mut self, c: char) {
        if c == '\n' {
            if self.text.is_empty() || self.skip > 0 {
                return;
            }
            let trimmed = self.text.trim_end_matches(' ').len();
            self.text.truncate(trimmed);
        }
        self.text.push(c);
    }

    fn flush(&mut self) {
        self.close_mark();
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        if self.text.is_empty() {
            self.kind = None;
            self.marks.clear();
        } else {
            self.emit();
        }
        self.open_mark();
    }

    fn emit(&mut self) {
        let end = self.text.len();
        let marks = std::mem::take(&mut self.marks)
            .into_iter()
            .map(|m| Mark { range: m.range.start..m.range.end.min(end), ..m })
            .filter(|m| m.range.start < m.range.end)
            .collect();
        let kind = self.kind.take().unwrap_or(if self.quote > 0 { Kind::Quote } else { Kind::Para });
        for id in self.waiting.drain(..) {
            self.out.anchors.entry(id).or_insert(self.out.blocks.len());
        }
        self.out.starts.push(self.start);
        self.out.blocks.push(Block { kind, text: std::mem::take(&mut self.text), marks });
    }
}

/// The text inside the first `name` element, tags removed.
pub fn inner_text(src: &str, name: &str) -> Option<String> {
    let mut depth = 0;
    let mut out = String::new();
    for token in tokens(src) {
        match token {
            Token::Tag(tag) if tag.name == name => {
                if tag.close {
                    return Some(squash(&out));
                }
                depth += 1;
            }
            Token::Text(text) if depth > 0 => out.push_str(&html_escape::decode_html_entities(text)),
            _ => {}
        }
    }
    (depth > 0).then(|| squash(&out))
}

pub fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_keep_inline_styles_and_drop_markup() {
        let p = blocks("<html><head><title>T</title><style>p{}</style></head><body><h2 id=\"c1\">One</h2>\n<p>A <i>fine</i>   day &amp; <b>night</b>.</p><p>Next</p></body></html>");
        assert_eq!(p.title.as_deref(), Some("T"));
        assert_eq!(p.blocks.len(), 3);
        assert_eq!(p.blocks[0].kind, Kind::Heading(2));
        assert_eq!(p.blocks[1].text, "A fine day & night.");
        assert_eq!(p.blocks[1].marks, vec![
            Mark { range: 2..6, italic: true, bold: false },
            Mark { range: 13..18, italic: false, bold: true },
        ]);
        assert_eq!(p.anchors["c1"], 0);
    }

    #[test]
    fn an_anchor_before_a_block_points_at_it() {
        let p = blocks("<p>one</p><a name=\"x\"></a><p>two</p>");
        assert_eq!(p.anchors["x"], 1);
    }

    #[test]
    fn broken_markup_still_gives_text() {
        let p = blocks("<p>one<p>two < three <br>four</div><blockquote>said</blockquote>");
        let texts: Vec<_> = p.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["one", "two < three\nfour", "said"]);
        assert_eq!(p.blocks[2].kind, Kind::Quote);
    }

    #[test]
    fn attributes_read_with_any_quotes() {
        let Some(Token::Tag(tag)) = tokens("<item id=one href='a b.xhtml' media-type=text/css />").next() else { panic!() };
        assert_eq!(tag.attr("href").as_deref(), Some("a b.xhtml"));
        assert_eq!(tag.attr("media-type").as_deref(), Some("text/css"));
        assert!(tag.empty);
    }
}
