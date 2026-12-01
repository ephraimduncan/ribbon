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
    /// A picture. The block's `image` says which; its text is the picture's description.
    Image,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub italic: bool,
    pub bold: bool,
}

/// A link in a block's text. The file's format knows where an `href` leads; `to` is the
/// chapter and block it found, and stays empty for a link that leaves the book.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub range: Range<usize>,
    pub href: String,
    pub to: Option<(usize, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
    pub marks: Vec<Mark>,
    pub links: Vec<Link>,
    /// Set in the middle of the column, as a caption or a title page is.
    pub center: bool,
    /// Where the file keeps the picture: a path in an EPUB, a record in a Kindle file.
    pub image: Option<String>,
}

impl Default for Kind {
    fn default() -> Kind {
        Kind::Para
    }
}

/// What a style sheet says about an element, as far as a reader's own typography follows it:
/// publishers mark headings, captions and emphasis with classes more often than with tags.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub italic: bool,
    pub bold: bool,
    pub center: bool,
    /// Type size as a multiple of the surrounding text's.
    pub size: f32,
}

impl Default for Style {
    fn default() -> Style {
        Style { italic: false, bold: false, center: false, size: 1.0 }
    }
}

impl Style {
    fn with(self, inner: Style) -> Style {
        Style { italic: self.italic || inner.italic, bold: self.bold || inner.bold, center: self.center || inner.center, size: self.size * inner.size }
    }
}

/// The class rules of a book's style sheets, by `tag.class` or `.class`.
#[derive(Default)]
pub struct Styles {
    rules: HashMap<String, Style>,
}

impl Styles {
    pub fn parse(css: &str) -> Styles {
        let mut rules: HashMap<String, Style> = HashMap::new();
        let plain: String = css.split("/*").enumerate().map(|(i, part)| if i == 0 { part } else { part.split_once("*/").map_or("", |(_, after)| after) }).collect();
        let mut rest = plain.as_str();
        while let Some(open) = rest.find('{') {
            let selectors = rest[..open].rsplit(['}', ';']).next().unwrap_or("").to_string();
            rest = &rest[open + 1..];
            // A media query holds rules of its own: read on into it.
            if selectors.trim_start().starts_with('@') && !selectors.contains("font-face") && !selectors.contains("page") {
                continue;
            }
            let close = rest.find('}').unwrap_or(rest.len());
            let style = declared(&rest[..close]);
            rest = rest.get(close + 1..).unwrap_or("");
            for selector in selectors.split(',') {
                // Only the element a rule ends on counts: `div.part p.first` styles `p.first`.
                let last = selector.split(|c: char| c.is_whitespace() || matches!(c, '>' | '+' | '~')).rfind(|s| !s.is_empty()).unwrap_or("");
                let last = last.split(':').next().unwrap_or("");
                if let Some((tag, class)) = last.split_once('.').filter(|(_, class)| !class.is_empty() && !class.contains(['.', '#', '['])) {
                    let rule = rules.entry(format!("{}.{class}", tag.to_ascii_lowercase())).or_default();
                    *rule = Style { size: if style.size == 1.0 { rule.size } else { style.size }, ..rule.with(style) };
                }
            }
        }
        Styles { rules }
    }

    fn of(&self, tag: &str, classes: &str) -> Style {
        classes.split_whitespace().flat_map(|class| [format!(".{class}"), format!("{tag}.{class}")]).filter_map(|key| self.rules.get(&key)).fold(Style::default(), |all, rule| all.with(*rule))
    }
}

/// The style a rule's declarations give.
fn declared(body: &str) -> Style {
    let mut style = Style::default();
    for declaration in body.split(';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        let value = value.trim().trim_end_matches("!important").trim().to_ascii_lowercase();
        match name.trim().to_ascii_lowercase().as_str() {
            "font-style" => style.italic = matches!(value.as_str(), "italic" | "oblique"),
            "font-weight" => style.bold = matches!(value.as_str(), "bold" | "bolder") || value.parse::<f32>().is_ok_and(|w| w >= 600.0),
            "text-align" => style.center = value == "center",
            "font-size" => style.size = font_size(&value).unwrap_or(1.0),
            _ => {}
        }
    }
    style
}

/// The size an HTML 3 font step stands for, 1 to 7 or relative to 3, as browsers draw them.
fn font_step(value: &str) -> Option<f32> {
    let step: i32 = value.trim().parse().ok()?;
    let step = if value.trim().starts_with(['+', '-']) { 3 + step } else { step };
    Some([0.63, 0.82, 1.0, 1.13, 1.5, 2.0, 3.0][(step.clamp(1, 7) - 1) as usize])
}

fn font_size(value: &str) -> Option<f32> {
    let number = |unit: &str, one: f32| value.strip_suffix(unit)?.trim().parse::<f32>().ok().map(|n| n / one);
    let size = match value {
        "xx-large" => Some(2.0),
        "x-large" => Some(1.5),
        "large" | "larger" => Some(1.2),
        "small" => Some(0.89),
        "smaller" => Some(0.83),
        "x-small" | "xx-small" => Some(0.75),
        _ => number("rem", 1.0).or_else(|| number("em", 1.0)).or_else(|| number("%", 100.0)).or_else(|| number("px", 16.0)).or_else(|| number("pt", 12.0)),
    };
    size.filter(|s| (0.3..6.0).contains(s))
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
pub fn blocks_with(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    let mut b = Builder { styles, out: Parsed::default(), text: String::new(), marks: Vec::new(), kind: None, start: 0, smallest: f32::INFINITY, open: Vec::new(), quote: 0, skip: 0, in_title: false, grouped: false, waiting: Vec::new(), links: Vec::new(), href: None };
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
    blocks_with(src, &Styles::default(), |name| name)
}

struct Builder<'a> {
    styles: &'a Styles,
    out: Parsed,
    text: String,
    marks: Vec<Mark>,
    kind: Option<Kind>,
    start: usize,
    /// The smallest type size any of the block's text is set in.
    smallest: f32,
    /// The elements the text is inside, outermost first, each with what it adds to the style.
    open: Vec<(String, Style)>,
    quote: u32,
    /// Depth inside elements whose text is not book text.
    skip: u32,
    in_title: bool,
    /// Inside an `hgroup`, whose parts are the lines of one heading.
    grouped: bool,
    waiting: Vec<String>,
    links: Vec<Link>,
    /// The link being read: where it starts in the text, and its target.
    href: Option<(usize, String)>,
}

fn is_block(name: &str) -> bool {
    matches!(name, "p" | "div" | "li" | "td" | "th" | "tr" | "dt" | "dd" | "pre" | "section" | "article" | "body" | "html" | "ul" | "ol" | "table" | "header" | "footer" | "aside" | "figure" | "figcaption" | "center" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn is_void(name: &str) -> bool {
    matches!(name, "br" | "hr" | "img" | "image" | "meta" | "link" | "input" | "col" | "mbp:pagebreak")
}

impl Builder<'_> {
    fn style(&self) -> Style {
        self.open.iter().fold(Style::default(), |all, (_, style)| all.with(*style))
    }

    fn tag(&mut self, name: &str, tag: &Tag) {
        if let Some(id) = tag.attr("id").or_else(|| if name == "a" { tag.attr("name") } else { None }) {
            self.waiting.push(id);
        }
        if tag.close {
            return self.close(name);
        }
        match name {
            "head" | "svg" | "math" | "guide" if !tag.empty => {
                self.flush();
                self.skip += 1;
            }
            "title" => self.in_title = true,
            "a" => {
                self.close_link();
                let href = tag.attr("href").or_else(|| tag.attr("l:href")).or_else(|| tag.attr("xlink:href")).or_else(|| Some(format!("filepos:{}", tag.attr("filepos")?.trim())));
                self.href = href.map(|href| (self.text.len(), href));
            }
            "br" => self.push_raw('\n'),
            "hr" | "mbp:pagebreak" => {
                self.flush();
                if name == "hr" && self.skip == 0 {
                    self.place(tag.at, Block { kind: Kind::Break, ..Block::default() });
                }
            }
            "img" | "image" => {
                let src = tag.attr("src").or_else(|| tag.attr("xlink:href")).or_else(|| tag.attr("l:href")).or_else(|| tag.attr("href")).or_else(|| Some(format!("recindex:{}", tag.attr("recindex")?.trim())));
                if let Some(src) = src {
                    self.flush();
                    self.place(tag.at, Block { kind: Kind::Image, text: tag.attr("alt").unwrap_or_default(), center: true, image: Some(src), ..Block::default() });
                }
            }
            _ => {}
        }
        if name == "hgroup" {
            self.flush();
            (self.kind, self.grouped, self.start) = (Some(Kind::Heading(2)), true, tag.at);
        } else if self.grouped && is_block(name) {
            self.push_raw('\n');
        } else if is_block(name) {
            self.flush();
            self.start = tag.at;
            match name.as_bytes() {
                [b'h', level @ b'1'..=b'6'] => self.kind = Some(Kind::Heading(level - b'0')),
                b"blockquote" => self.quote += 1,
                // A paragraph ends where the next begins, closed or not.
                b"p" if self.open.last().is_some_and(|(top, _)| top == "p") => drop(self.open.pop()),
                _ => {}
            }
        }
        if !tag.empty && !is_void(name) {
            let own = match name {
                "i" | "em" | "cite" | "dfn" | "var" => Style { italic: true, ..Style::default() },
                "b" | "strong" => Style { bold: true, ..Style::default() },
                "center" => Style { center: true, ..Style::default() },
                // Old Mobipocket files size their headings with `<font size="5">`.
                "font" => Style { size: tag.attr("size").and_then(|size| font_step(&size)).unwrap_or(1.0), ..Style::default() },
                _ => Style { center: tag.attr("align").is_some_and(|a| a.eq_ignore_ascii_case("center")), ..Style::default() },
            };
            let style = own.with(self.styles.of(name, &tag.attr("class").unwrap_or_default()));
            self.close_mark();
            self.open.push((name.to_string(), style));
            self.open_mark();
        }
    }

    fn close(&mut self, name: &str) {
        match name {
            "head" | "svg" | "math" | "guide" => {
                self.flush();
                self.skip = self.skip.saturating_sub(1);
            }
            "title" => self.in_title = false,
            "a" => drop(self.close_link()),
            "blockquote" => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            "hgroup" => {
                self.flush();
                self.grouped = false;
            }
            name if is_block(name) && !self.grouped => self.flush(),
            _ => {}
        }
        if let Some(at) = self.open.iter().rposition(|(open, _)| open == name) {
            self.close_mark();
            self.open.truncate(at);
            self.open_mark();
        }
    }

    fn open_mark(&mut self) {
        let style = self.style();
        if style.italic || style.bold {
            let at = self.text.len();
            self.marks.push(Mark { range: at..at, italic: style.italic, bold: style.bold });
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
        if !raw.trim().is_empty() {
            self.smallest = self.smallest.min(self.style().size);
        }
        // Ribbon hyphenates for itself, so the book's own soft hyphens go.
        for c in html_escape::decode_html_entities(raw).chars().filter(|c| *c != '\u{ad}') {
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

    /// Ends the link being read and gives back its target, so a link that runs on into the
    /// next block can start again there.
    fn close_link(&mut self) -> Option<String> {
        let (start, href) = self.href.take()?;
        let end = self.text.trim_end().len();
        if start < end {
            self.links.push(Link { range: start..end, href: href.clone(), to: None });
        }
        Some(href)
    }

    fn flush(&mut self) {
        self.close_mark();
        let href = self.close_link();
        let end = self.text.trim_end().len();
        self.text.truncate(end);
        if self.text.is_empty() {
            self.kind = None;
            self.smallest = f32::INFINITY;
            self.marks.clear();
            self.links.clear();
        } else {
            self.emit();
        }
        self.open_mark();
        self.href = href.map(|href| (0, href));
    }

    fn emit(&mut self) {
        let text = std::mem::take(&mut self.text);
        let end = text.len();
        let marks: Vec<Mark> = std::mem::take(&mut self.marks)
            .into_iter()
            .map(|m| Mark { range: m.range.start..m.range.end.min(end), ..m })
            .filter(|m| m.range.start < m.range.end)
            .collect();
        let style = self.style();
        // A short line set larger or all in bold is a heading, whatever tag holds it.
        let short = text.chars().count() <= 120;
        let all_bold = marks.len() == 1 && marks[0].bold && marks[0].range == (0..end) && text.split_whitespace().count() <= 12 && !text.ends_with('.');
        let styled = match std::mem::replace(&mut self.smallest, f32::INFINITY) {
            size if short && size >= 1.3 => Some(Kind::Heading(2)),
            size if short && (size >= 1.1 || all_bold) => Some(Kind::Heading(3)),
            _ => None,
        };
        let kind = self.kind.take().or(styled).unwrap_or(if self.quote > 0 { Kind::Quote } else { Kind::Para });
        let links = std::mem::take(&mut self.links);
        self.place(self.start, Block { kind, text, marks, links, center: style.center, image: None });
    }

    /// Adds a block, and points the ids read since the last one at it.
    fn place(&mut self, at: usize, block: Block) {
        for id in self.waiting.drain(..) {
            self.out.anchors.entry(id).or_insert(self.out.blocks.len());
        }
        self.out.starts.push(at);
        self.out.blocks.push(block);
    }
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
    fn links_keep_their_target_and_their_place_in_the_text() {
        let p = blocks("<p>See <a href=\"ch2.xhtml#top\">chapter <i>two</i></a>.</p><p><a filepos=0000123>Old</a></p>");
        assert_eq!(p.blocks[0].links, vec![Link { range: 4..15, href: "ch2.xhtml#top".into(), to: None }]);
        assert_eq!(p.blocks[1].links[0].href, "filepos:0000123");
    }

    #[test]
    fn classes_from_the_style_sheet_make_headings_and_emphasis() {
        let styles = Styles::parse(".bh { font-weight: bold; text-indent: 0 } .ct, p.big { font-size: 1.41667em; text-align: center } span.i { font-style: italic } @media print { .x { font-size: 3em } }");
        let p = blocks_with("<p class=\"ct\">Geography</p><p class=\"bh\"><a href=\"toc.html#a\">The Rift Valley</a></p><p>The <span class=\"i\">third</span> zone.</p><p class=\"bh\">A long sentence set in bold type is still a sentence, and it ends with a full stop.</p>", &styles, |name| name);
        assert_eq!((p.blocks[0].kind, p.blocks[0].center), (Kind::Heading(2), true));
        assert_eq!(p.blocks[1].kind, Kind::Heading(3));
        assert_eq!(p.blocks[1].links[0].range, 0..15);
        assert_eq!(p.blocks[2].marks, vec![Mark { range: 4..9, italic: true, bold: false }]);
        assert_eq!(p.blocks[3].kind, Kind::Para);
    }

    #[test]
    fn old_markup_sizes_and_centres_with_attributes() {
        let p = blocks("<p align=\"center\"><font size=\"5\">II</font></p><p align=\"justify\">One evening.</p>");
        assert_eq!((p.blocks[0].kind, p.blocks[0].center), (Kind::Heading(2), true));
        assert_eq!((p.blocks[1].kind, p.blocks[1].center), (Kind::Para, false));
    }

    #[test]
    fn a_heading_group_is_one_heading_in_lines() {
        let p = blocks("<hgroup><h2>I</h2><p>Loomings</p></hgroup><p>Call me Ishmael.</p>");
        assert_eq!((p.blocks[0].kind, p.blocks[0].text.as_str()), (Kind::Heading(2), "I\nLoomings"));
        assert_eq!(p.blocks[1].kind, Kind::Para);
    }

    #[test]
    fn pictures_are_blocks_of_their_own() {
        let p = blocks("<p>Before <img src=\"../images/map.jpeg\" alt=\"A map\"/> after</p><svg><image xlink:href=\"cover.jpg\"/></svg>");
        let seen: Vec<_> = p.blocks.iter().map(|b| (b.kind, b.text.as_str(), b.image.as_deref())).collect();
        assert_eq!(seen, [(Kind::Para, "Before", None), (Kind::Image, "A map", Some("../images/map.jpeg")), (Kind::Para, "after", None), (Kind::Image, "", Some("cover.jpg"))]);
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
