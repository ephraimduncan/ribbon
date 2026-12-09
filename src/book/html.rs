//! A lenient reader for the markup inside ebooks: XHTML chapters, old Mobipocket HTML, OPF and
//! NCX files, and FictionBook XML. Books in the wild are often malformed, so nothing here fails.

use crate::hash::FastMap;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

pub enum Token<'a> {
    Tag(Tag<'a>),
    Text(&'a str),
}

pub struct Tag<'a> {
    pub name: Cow<'a, str>,
    pub close: bool,
    pub empty: bool,
    /// Byte offset of the tag's `<` in the source.
    pub at: usize,
    attrs: &'a str,
}

impl<'a> Tag<'a> {
    pub fn attr_raw(&self, name: &str) -> Option<&'a str> {
        if self.attrs.is_empty() {
            return None;
        }
        let mut found = None;
        for_each_attr(self.attrs, |k, v| {
            if k.eq_ignore_ascii_case(name) {
                found = Some(v);
                return false;
            }
            true
        });
        found
    }

    pub fn attr_cow(&self, name: &str) -> Option<Cow<'a, str>> {
        decode_attr(self.attr_raw(name)?)
    }

    pub fn attr(&self, name: &str) -> Option<String> {
        self.attr_cow(name).map(Cow::into_owned)
    }
}

#[inline]
fn decode_attr(value: &str) -> Option<Cow<'_, str>> {
    if find_byte(value.as_bytes(), b'&').is_some() {
        Some(html_escape::decode_html_entities(value))
    } else {
        Some(Cow::Borrowed(value))
    }
}

/// Visits every `(key, raw_value)` attribute pair in `attrs` in one pass, stopping if `visit` returns false.
#[inline]
fn for_each_attr<'a>(attrs: &'a str, mut visit: impl FnMut(&'a str, &'a str) -> bool) {
    let bytes = attrs.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let key_start = i;
        while i < len && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            if !visit(key, "") {
                return;
            }
            break;
        }
        let val = match bytes[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                let val_start = i;
                let close = find_byte(&bytes[i..], q).map_or(len, |rel| i + rel);
                i = (close + 1).min(len);
                &attrs[val_start..close]
            }
            _ => {
                let val_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &attrs[val_start..i]
            }
        };
        if !visit(key, val) {
            return;
        }
    }
}

/// All attributes `Builder::tag` inspects, extracted in a single pass over `tag.attrs`.
#[derive(Default)]
struct TagAttrs<'a> {
    id: Option<&'a str>,
    name: Option<&'a str>,
    class: Option<&'a str>,
    style: Option<&'a str>,
    align: Option<&'a str>,
    href: Option<&'a str>,
    l_href: Option<&'a str>,
    xlink_href: Option<&'a str>,
    filepos: Option<&'a str>,
    src: Option<&'a str>,
    recindex: Option<&'a str>,
    alt: Option<&'a str>,
    width: Option<&'a str>,
    size: Option<&'a str>,
    value: Option<&'a str>,
}

impl<'a> TagAttrs<'a> {
    fn parse(attrs: &'a str) -> TagAttrs<'a> {
        let mut out = TagAttrs::default();
        if attrs.is_empty() {
            return out;
        }
        for_each_attr(attrs, |k, v| {
            // Fast length dispatch avoids redundant case-insensitive comparisons.
            match k.len() {
                2 if k.eq_ignore_ascii_case("id") => {
                    if out.id.is_none() {
                        out.id = Some(v);
                    }
                }
                3 => {
                    if k.eq_ignore_ascii_case("src") && out.src.is_none() {
                        out.src = Some(v);
                    } else if k.eq_ignore_ascii_case("alt") && out.alt.is_none() {
                        out.alt = Some(v);
                    }
                }
                4 => {
                    if k.eq_ignore_ascii_case("href") && out.href.is_none() {
                        out.href = Some(v);
                    } else if k.eq_ignore_ascii_case("name") && out.name.is_none() {
                        out.name = Some(v);
                    } else if k.eq_ignore_ascii_case("size") && out.size.is_none() {
                        out.size = Some(v);
                    }
                }
                5 => {
                    if k.eq_ignore_ascii_case("class") && out.class.is_none() {
                        out.class = Some(v);
                    } else if k.eq_ignore_ascii_case("style") && out.style.is_none() {
                        out.style = Some(v);
                    } else if k.eq_ignore_ascii_case("align") && out.align.is_none() {
                        out.align = Some(v);
                    } else if k.eq_ignore_ascii_case("width") && out.width.is_none() {
                        out.width = Some(v);
                    } else if k.eq_ignore_ascii_case("value") && out.value.is_none() {
                        out.value = Some(v);
                    }
                }
                6 if k.eq_ignore_ascii_case("l:href") && out.l_href.is_none() => out.l_href = Some(v),
                7 if k.eq_ignore_ascii_case("filepos") && out.filepos.is_none() => out.filepos = Some(v),
                8 if k.eq_ignore_ascii_case("recindex") && out.recindex.is_none() => out.recindex = Some(v),
                10 if k.eq_ignore_ascii_case("xlink:href") && out.xlink_href.is_none() => out.xlink_href = Some(v),
                _ => {}
            }
            true
        });
        out
    }
}

/// Fast 8-byte SWAR scan for a single byte `needle` inside `haystack`.
#[inline]
pub(crate) fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let len = haystack.len();
    let mut i = 0usize;
    if len >= 8 {
        let mask = LO * (needle as u64);
        while i + 8 <= len {
            let word = u64::from_ne_bytes(haystack[i..i + 8].try_into().unwrap());
            let x = word ^ mask;
            let hit = x.wrapping_sub(LO) & !x & HI;
            if hit != 0 {
                #[cfg(target_endian = "little")]
                let off = (hit.trailing_zeros() >> 3) as usize;
                #[cfg(target_endian = "big")]
                let off = (hit.leading_zeros() >> 3) as usize;
                return Some(i + off);
            }
            i += 8;
        }
    }
    while i < len {
        if haystack[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Fast 8-byte SWAR scan for `lo` or `hi` (used for ASCII case-insensitive first-byte matching).
#[inline]
pub(crate) fn find_byte2(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    if a == b {
        return find_byte(haystack, a);
    }
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    let len = haystack.len();
    let mut i = 0usize;
    if len >= 8 {
        let ma = LO * (a as u64);
        let mb = LO * (b as u64);
        while i + 8 <= len {
            let word = u64::from_ne_bytes(haystack[i..i + 8].try_into().unwrap());
            let xa = word ^ ma;
            let xb = word ^ mb;
            let hit = (xa.wrapping_sub(LO) & !xa & HI) | (xb.wrapping_sub(LO) & !xb & HI);
            if hit != 0 {
                #[cfg(target_endian = "little")]
                let off = (hit.trailing_zeros() >> 3) as usize;
                #[cfg(target_endian = "big")]
                let off = (hit.leading_zeros() >> 3) as usize;
                return Some(i + off);
            }
            i += 8;
        }
    }
    while i < len {
        let byte = haystack[i];
        if byte == a || byte == b {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[derive(Clone, Copy)]
pub struct Tokens<'a> {
    src: &'a str,
    at: usize,
}

pub fn tokens(src: &str) -> Tokens<'_> {
    Tokens { src, at: 0 }
}

/// Finds `needle` (already lowercase ASCII) inside `haystack` without allocating.
/// Uses an 8-byte two-character SWAR filter (first + last byte simultaneously) for `nlen >= 2`.
#[inline]
pub(crate) fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let nlen = needle.len();
    if nlen == 0 || haystack.len() < nlen {
        return None;
    }
    let first_lo = needle[0];
    let first_hi = first_lo.to_ascii_uppercase();
    if nlen == 1 {
        return find_byte2(haystack, first_lo, first_hi);
    }
    let last_idx = nlen - 1;
    let last_lo = needle[last_idx];
    let last_hi = last_lo.to_ascii_uppercase();
    let limit = haystack.len() - nlen;
    let mut i = 0usize;

    if limit >= 7 {
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        const CASE: u64 = 0x2020_2020_2020_2020;
        let first_alpha = first_lo != first_hi;
        let last_alpha = last_lo != last_hi;
        let m_first = LO * (first_lo as u64);
        let m_last = LO * (last_lo as u64);
        let swar_end = limit - 7;
        while i <= swar_end {
            let w0 = u64::from_ne_bytes(haystack[i..i + 8].try_into().unwrap());
            let w1 = u64::from_ne_bytes(haystack[i + last_idx..i + last_idx + 8].try_into().unwrap());
            let x0 = if first_alpha { (w0 | CASE) ^ m_first } else { w0 ^ m_first };
            let x1 = if last_alpha { (w1 | CASE) ^ m_last } else { w1 ^ m_last };
            let mut hit = (x0.wrapping_sub(LO) & !x0 & HI) & (x1.wrapping_sub(LO) & !x1 & HI);
            while hit != 0 {
                #[cfg(target_endian = "little")]
                let off = (hit.trailing_zeros() >> 3) as usize;
                #[cfg(target_endian = "big")]
                let off = (hit.leading_zeros() >> 3) as usize;
                let pos = i + off;
                if nlen == 2 || haystack[pos + 1..pos + last_idx].eq_ignore_ascii_case(&needle[1..last_idx]) {
                    return Some(pos);
                }
                #[cfg(target_endian = "little")]
                {
                    hit &= hit - 1;
                }
                #[cfg(target_endian = "big")]
                {
                    hit &= !(0x80u64 << (56 - off * 8));
                }
            }
            i += 8;
        }
    }

    while i <= limit {
        let Some(rel) = find_byte2(&haystack[i..=limit], first_lo, first_hi) else {
            return None;
        };
        i += rel;
        let tail = haystack[i + last_idx];
        if (tail == last_lo || tail == last_hi) && haystack[i..i + nlen].eq_ignore_ascii_case(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        let src_bytes = self.src.as_bytes();
        let src_len = src_bytes.len();
        loop {
            if self.at >= src_len {
                return None;
            }
            let rest = &self.src[self.at..];
            let bytes = rest.as_bytes();
            if bytes[0] != b'<' || !starts_markup(bytes) {
                let first = if bytes[0] < 0x80 { 1 } else { rest.chars().next().map_or(1, char::len_utf8) };
                let end = find_byte(&bytes[first..], b'<').map_or(rest.len(), |i| i + first);
                self.at += end;
                return Some(Token::Text(&rest[..end]));
            }
            if bytes.len() >= 9 && bytes[1] == b'!' && bytes.starts_with(b"<![CDATA[") {
                let body = &rest[9..];
                let end = body.find("]]>").unwrap_or(body.len());
                self.at += (9 + end + 3).min(rest.len());
                return Some(Token::Text(&body[..end]));
            }
            if bytes.len() >= 4 && bytes[1] == b'!' && bytes[2] == b'-' && bytes[3] == b'-' {
                self.at += rest.find("-->").map_or(rest.len(), |i| i + 3);
                continue;
            }
            let at = self.at;
            let end = tag_end(bytes);
            self.at += end;
            if bytes.len() >= 2 && matches!(bytes[1], b'!' | b'?') {
                continue;
            }
            let inner = rest[1..end].trim_end_matches('>');
            let close = inner.starts_with('/');
            let inner = inner.trim_start_matches('/');
            let inner_bytes = inner.as_bytes();
            let mut name_end = 0;
            while name_end < inner_bytes.len() && inner_bytes[name_end] != b'/' && !inner_bytes[name_end].is_ascii_whitespace() {
                name_end += 1;
            }
            let raw_name = &inner[..name_end];
            let name = if raw_name.bytes().any(|b| b.is_ascii_uppercase()) {
                Cow::Owned(raw_name.to_ascii_lowercase())
            } else {
                Cow::Borrowed(raw_name)
            };
            let attrs = &inner[name_end..];
            let empty = attrs.trim_end().ends_with('/');
            if !close && !empty {
                let close_needle: Option<&[u8]> = match name.as_ref() {
                    "script" => Some(b"</script"),
                    "style" => Some(b"</style"),
                    _ => None,
                };
                if let Some(needle) = close_needle {
                    let tail = src_bytes.get(self.at..).unwrap_or(&[]);
                    let skip = find_ascii_ci(tail, needle).unwrap_or(tail.len());
                    self.at += skip;
                }
            }
            return Some(Token::Tag(Tag { name, close, empty, at, attrs }));
        }
    }
}

#[inline]
fn starts_markup(bytes: &[u8]) -> bool {
    matches!(bytes.get(1), Some(&b) if b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
}

/// The length of the tag at the start of `bytes`, its `>` included. A `>` inside a quoted
/// attribute does not end the tag.
#[inline]
pub(crate) fn tag_end(bytes: &[u8]) -> usize {
    let mut quote = 0u8;
    let mut before = b' ';
    for (i, &b) in bytes.iter().enumerate() {
        if quote == 0 {
            if b == b'>' {
                return i + 1;
            }
            if (b == b'"' || b == b'\'') && before == b'=' {
                quote = b;
            }
        } else if b == quote {
            quote = 0;
        }
        if b > b' ' {
            before = b;
        }
    }
    bytes.len()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A heading with its level, 1 to 6. The sixth is also a heading that the book sets as
    /// small as its text, which is not the title of a chapter.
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
    /// Where the book's style sheet sets the block: a caption in the middle, a source at the right.
    pub align: Align,
    /// From a paragraph element, which stands apart from the next where the book does not
    /// indent its paragraphs.
    pub paragraph: bool,
    /// Set smaller than the text around it, as a caption is.
    pub small: bool,
    /// A picture the book wants as wide as the column.
    pub wide: bool,
    /// Where the file keeps the picture: a path in an EPUB, a record in a Kindle file.
    pub image: Option<String>,
    /// How many bytes at the start of the text are the bullet or the number of a list item,
    /// with the space after it.
    pub marker: usize,
    /// How far the lines after the first stand in from it, in ems: a hanging indent.
    pub hang: f32,
    /// The book sets space over the block, where most of its text has none.
    pub spaced: bool,
    /// The book starts the block at the margin, whether or not it indents its paragraphs.
    pub unindented: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

impl Default for Kind {
    fn default() -> Kind {
        Kind::Para
    }
}

/// What a style sheet says about an element, as far as a reader's own typography follows it:
/// publishers mark headings, captions and emphasis with classes more often than with tags.
/// A field is `None` where the rules say nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    italic: Option<bool>,
    bold: Option<bool>,
    align: Option<Align>,
    /// Set in capitals: `text-transform: uppercase`.
    upper: Option<bool>,
    size: Option<Size>,
    /// The space at the left of the element, in ems.
    margin: Option<f32>,
    padding: Option<f32>,
    /// How far the first line stands in from the lines after it, in ems.
    indent: Option<f32>,
    /// As wide as what holds it: `width: 100%`.
    wide: Option<bool>,
    display: Option<Display>,
    /// Raised above the line, as the number of a note or a verse is.
    raised: Option<bool>,
    /// Set below the line, as the 2 of CO2 is.
    lowered: Option<bool>,
    /// The space over and under the element, in ems.
    above: Option<f32>,
    below: Option<f32>,
    /// The height the rules give the element, in ems. An element with a height and no text
    /// is there for its space.
    height: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    /// A multiple of the size of the text around the element.
    Times(f32),
    /// A multiple of the size that a book's text has when no rule sets one.
    Fixed(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Display {
    Inline,
    Block,
    None,
}

impl Style {
    /// This style with a later rule for the same element laid over it.
    #[inline]
    fn over(self, later: Style) -> Style {
        Style {
            italic: later.italic.or(self.italic),
            bold: later.bold.or(self.bold),
            align: later.align.or(self.align),
            upper: later.upper.or(self.upper),
            size: later.size.or(self.size),
            margin: later.margin.or(self.margin),
            padding: later.padding.or(self.padding),
            indent: later.indent.or(self.indent),
            wide: later.wide.or(self.wide),
            display: later.display.or(self.display),
            raised: later.raised.or(self.raised),
            lowered: later.lowered.or(self.lowered),
            above: later.above.or(self.above),
            below: later.below.or(self.below),
            height: later.height.or(self.height),
        }
    }

    /// The style of the text in an element with this style, inside text of the style `outer`.
    /// Emphasis, alignment and the first-line indent pass down. Sizes multiply and margins add up.
    /// The space over and under an element and its height are its own.
    #[inline]
    fn inside(self, outer: Style) -> Style {
        let size = match (self.size, outer.size) {
            (Some(Size::Times(by)), Some(Size::Times(of))) => Some(Size::Times((by * of).clamp(0.1, 10.0))),
            (Some(Size::Times(by)), Some(Size::Fixed(of))) => Some(Size::Fixed((by * of).clamp(0.1, 10.0))),
            (own, around) => own.or(around),
        };
        let sum = |own: Option<f32>, around: Option<f32>| Some(own.unwrap_or(0.0) + around.unwrap_or(0.0));
        Style {
            size,
            margin: sum(self.margin, outer.margin),
            padding: sum(self.padding, outer.padding),
            wide: self.wide,
            display: if outer.display == Some(Display::None) { outer.display } else { self.display },
            above: self.above,
            below: self.below,
            height: self.height,
            ..outer.over(self)
        }
    }

    /// The size of the text, as a multiple of the size that a book's text has when no rule sets one.
    #[inline]
    fn scale(&self) -> f32 {
        match self.size {
            Some(Size::Times(scale) | Size::Fixed(scale)) => scale,
            None => 1.0,
        }
    }

    /// How far the first line of a block stands in from the edge, in ems.
    #[inline]
    fn inset(&self) -> f32 {
        self.margin.unwrap_or(0.0) + self.padding.unwrap_or(0.0) + self.indent.unwrap_or(0.0).min(0.0)
    }
}

/// The rules of a book's style sheets.
#[derive(Clone, Default)]
pub struct Styles {
    rules: Vec<Rule>,
    /// Per-tag pre-merged bare style `(0, 1)` plus indices of descendant rules ending in that bare tag.
    by_tag: FastMap<String, (Style, Vec<usize>)>,
    /// Rules whose last step names at least one class, keyed by its first class.
    by_class: FastMap<String, Vec<usize>>,
}

/// One selector with what it declares.
#[derive(Clone)]
struct Rule {
    /// The elements the selector names, outermost first: two for `div.poem p`.
    steps: Vec<Step>,
    style: Style,
    /// How many classes and how many tags the selector names. A rule with more wins.
    weight: (usize, usize),
}

#[derive(Clone)]
struct Step {
    /// Empty for any tag.
    tag: String,
    classes: Vec<String>,
}

impl Step {
    /// An id, an attribute or a state such as `:first-child` picks some of the elements, and
    /// this reader cannot tell which. A rule with one of them is left out.
    fn parse(text: &str) -> Option<Step> {
        if text.contains(['#', '[', ':', '*', '@']) {
            return None;
        }
        let mut parts = text.split('.');
        let tag = parts.next()?.to_ascii_lowercase();
        Some(Step { tag, classes: parts.map(String::from).collect() })
    }

    #[inline]
    fn fits(&self, tag: &str, classes: &str) -> bool {
        if !self.tag.is_empty() && self.tag != tag {
            return false;
        }
        match self.classes.as_slice() {
            [] => true,
            [one] => classes == one || (classes.len() > one.len() && classes.split_whitespace().any(|c| c == one)),
            many => many.iter().all(|class| classes.split_whitespace().any(|c| c == class)),
        }
    }
}

/// An element the text is inside.
struct Open<'a> {
    name: Cow<'a, str>,
    classes: Cow<'a, str>,
    display: Option<Display>,
    /// The cascaded style of text inside this element.
    computed: Style,
    /// How many blocks the document had when the element opened.
    blocks: usize,
    /// The element's own height and the space under it, in ems.
    height: f32,
    below: f32,
}

impl Styles {
    pub fn parse(css: &str) -> Styles {
        let mut styles = Styles::default();
        styles.parse_into(css);
        styles
    }

    pub fn parse_into(&mut self, css: &str) {
        if css.trim().is_empty() {
            return;
        }
        let plain: Cow<'_, str> = if css.contains("/*") {
            Cow::Owned(css.split("/*").enumerate().map(|(i, part)| if i == 0 { part } else { part.split_once("*/").map_or("", |(_, after)| after) }).collect())
        } else {
            Cow::Borrowed(css)
        };
        let mut rest = plain.as_ref();
        while let Some(open) = rest.find('{') {
            let selectors = rest[..open].rsplit(['}', ';']).next().unwrap_or("");
            rest = &rest[open + 1..];
            // A media query holds rules of its own: read on into it.
            if selectors.trim_start().starts_with('@') && !selectors.contains("font-face") && !selectors.contains("page") {
                continue;
            }
            let close = rest.find('}').unwrap_or(rest.len());
            let style = declared(&rest[..close]);
            rest = rest.get(close + 1..).unwrap_or("");
            // `p + p` and `h2 ~ p` are about the element before, which this reader does not keep.
            for selector in selectors.split(',').filter(|selector| !selector.contains(['+', '~'])) {
                let steps: Option<Vec<Step>> = if selector.contains('>') {
                    selector.replace('>', " ").split_whitespace().map(Step::parse).collect()
                } else {
                    selector.split_whitespace().map(Step::parse).collect()
                };
                let Some(steps) = steps else { continue };
                let Some(last) = steps.last() else { continue };
                if steps.len() == 1 && last.classes.is_empty() && !last.tag.is_empty() {
                    // Bare single-tag rule has the lowest non-zero weight `(0, 1)`; merge directly in order.
                    let slot = self.by_tag.entry(last.tag.clone()).or_default();
                    slot.0 = slot.0.over(style);
                    continue;
                }
                let weight = (steps.iter().map(|step| step.classes.len()).sum(), steps.iter().filter(|step| !step.tag.is_empty()).count());
                let idx = self.rules.len();
                if let Some(class) = last.classes.first() {
                    self.by_class.entry(class.clone()).or_default().push(idx);
                } else {
                    self.by_tag.entry(last.tag.clone()).or_default().1.push(idx);
                }
                self.rules.push(Rule { steps, style, weight });
            }
        }
    }

    /// What the rules say of an element inside the elements `open`. A rule that names more
    /// goes over one that names less, and a later rule over an earlier one.
    #[inline]
    fn of(&self, tag: &str, classes: &str, open: &[Open<'_>], scratch: &mut Vec<usize>) -> Style {
        if self.by_tag.is_empty() && self.by_class.is_empty() {
            return Style::default();
        }
        let (base, complex) = match self.by_tag.get(tag) {
            Some((s, list)) => (*s, list.as_slice()),
            None => (Style::default(), &[][..]),
        };
        if complex.is_empty() && (classes.is_empty() || self.by_class.is_empty()) {
            return base;
        }
        scratch.clear();
        let check = |indices: &[usize], scratch: &mut Vec<usize>| {
            for &i in indices {
                let (last, outer) = self.rules[i].steps.split_last().expect("a rule has a step");
                if !last.fits(tag, classes) {
                    continue;
                }
                if outer.is_empty() {
                    scratch.push(i);
                } else {
                    let mut around = open.iter();
                    if outer.iter().all(|step| around.any(|el| step.fits(&el.name, &el.classes))) {
                        scratch.push(i);
                    }
                }
            }
        };
        if !complex.is_empty() {
            check(complex, scratch);
        }
        if !classes.is_empty() {
            if !classes.as_bytes().iter().any(u8::is_ascii_whitespace) {
                if let Some(list) = self.by_class.get(classes) {
                    check(list, scratch);
                }
            } else {
                for class in classes.split_whitespace() {
                    if let Some(list) = self.by_class.get(class) {
                        check(list, scratch);
                    }
                }
            }
        }
        if scratch.is_empty() {
            return base;
        }
        if scratch.len() == 1 {
            return base.over(self.rules[scratch[0]].style);
        }
        scratch.sort_unstable_by_key(|&i| (self.rules[i].weight, i));
        scratch.iter().fold(base, |all, &i| all.over(self.rules[i].style))
    }
}

/// The style sheets a document carries in its own `<style>` elements.
#[cfg(test)]
pub fn embedded(src: &str) -> String {
    let mut out = String::new();
    let mut rest = src;
    while let Some(at) = find_ascii_ci(rest.as_bytes(), b"<style") {
        let after = &rest[at + 6..];
        if !after.as_bytes().first().is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')) {
            rest = after;
            continue;
        }
        let end = tag_end(after.as_bytes());
        if !after[..end].ends_with('>') {
            break;
        }
        let head = &after[..end - 1];
        rest = &after[end..];
        if head.trim_end().ends_with('/') {
            continue;
        }
        let close = find_ascii_ci(rest.as_bytes(), b"</style").unwrap_or(rest.len());
        out.push_str(&rest[..close]);
        out.push('\n');
        rest = &rest[close..];
    }
    out
}

/// The style a rule's declarations give.
fn declared(body: &str) -> Style {
    let mut style = Style::default();
    if body.is_empty() {
        return style;
    }
    for declaration in body.split(';') {
        let Some((name, value)) = declaration.split_once(':') else { continue };
        let value = value.trim().trim_end_matches("!important").trim();
        let value_cow: Cow<'_, str> = if value.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(value.to_ascii_lowercase())
        } else {
            Cow::Borrowed(value)
        };
        let value = value_cow.as_ref();
        let name = name.trim();
        let name_cow: Cow<'_, str> = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(name.to_ascii_lowercase())
        } else {
            Cow::Borrowed(name)
        };
        match name_cow.as_ref() {
            "font-style" => style.italic = Some(matches!(value, "italic" | "oblique")),
            "font-weight" => style.bold = Some(matches!(value, "bold" | "bolder") || value.parse::<f32>().is_ok_and(|w| w >= 600.0)),
            "text-align" => {
                style.align = match value {
                    "center" => Some(Align::Center),
                    "right" | "end" => Some(Align::End),
                    _ => Some(Align::Start),
                }
            }
            "text-transform" => style.upper = Some(value == "uppercase"),
            "font-size" => style.size = font_size(value),
            "margin-left" => style.margin = length(value),
            "margin-top" => style.above = length(value),
            "margin-bottom" => style.below = length(value),
            "padding-left" => style.padding = length(value),
            "margin" => (style.above, style.below, style.margin) = (side(value, 0), side(value, 2), side(value, 3)),
            "padding" => style.padding = side(value, 3),
            "text-indent" => style.indent = length(value),
            "width" => style.wide = Some(value == "100%"),
            // A share of the page's height, and a page is about 1.4 times as tall as it is wide.
            "height" => style.height = length(value).map(|ems| if value.ends_with('%') { ems * 1.4 } else { ems }),
            "vertical-align" => (style.raised, style.lowered) = (Some(value == "super"), Some(value == "sub")),
            "display" => {
                style.display = match value {
                    "none" => Some(Display::None),
                    "inline" | "inline-block" => Some(Display::Inline),
                    _ => Some(Display::Block),
                }
            }
            _ => {}
        }
    }
    style
}

/// A length in ems. A percentage is a share of the page's width, which a book sets about
/// 30 ems wide.
fn length(value: &str) -> Option<f32> {
    if value == "0" {
        return Some(0.0);
    }
    let units = [("rem", 1.0), ("em", 1.0), ("px", 1.0 / 16.0), ("pt", 1.0 / 12.0), ("in", 6.0), ("cm", 2.36), ("mm", 0.236), ("%", 0.3)];
    units.iter().find_map(|(unit, ems)| Some(value.strip_suffix(unit)?.trim().parse::<f32>().ok()? * ems).filter(|n| n.is_finite()))
}

/// One side of a `margin` or a `padding` given as one to four lengths: 0 for the top, then
/// the right, the bottom and the left.
fn side(value: &str, side: usize) -> Option<f32> {
    let mut it = value.split_whitespace();
    let a = it.next()?;
    let Some(b) = it.next() else { return length(a) };
    let Some(c) = it.next() else { return length(if side % 2 == 0 { a } else { b }) };
    let Some(d) = it.next() else { return length([a, b, c, b][side]) };
    if it.next().is_some() {
        return None;
    }
    length([a, b, c, d][side])
}

/// The size an HTML 3 font step stands for, 1 to 7 or relative to 3, as browsers draw them.
fn font_step(value: &str) -> Option<f32> {
    let step: i32 = value.trim().parse().ok()?;
    let step = if value.trim().starts_with(['+', '-']) { 3i32.saturating_add(step) } else { step };
    Some([0.63, 0.82, 1.0, 1.13, 1.5, 2.0, 3.0][(step.clamp(1, 7) - 1) as usize])
}

fn font_size(value: &str) -> Option<Size> {
    let number = |unit: &str| value.strip_suffix(unit)?.trim().parse::<f32>().ok();
    let size = match value {
        "xx-large" => Size::Fixed(2.0),
        "x-large" => Size::Fixed(1.5),
        "large" => Size::Fixed(1.2),
        "medium" => Size::Fixed(1.0),
        "small" => Size::Fixed(0.89),
        "x-small" | "xx-small" => Size::Fixed(0.75),
        "larger" => Size::Times(1.2),
        "smaller" => Size::Times(0.83),
        _ => number("rem").or_else(|| number("em")).map(Size::Times)
            .or_else(|| number("%").map(|n| Size::Times(n / 100.0)))
            .or_else(|| number("px").map(|n| Size::Fixed(n / 16.0)))
            .or_else(|| number("pt").map(|n| Size::Fixed(n / 12.0)))?,
    };
    let (Size::Times(scale) | Size::Fixed(scale)) = size;
    (0.3..6.0).contains(&scale).then_some(size)
}

#[derive(Default)]
pub struct Parsed {
    pub blocks: Vec<Block>,
    /// What the style sheet gives each block, until `settle` weighs it against the whole book.
    raw: Vec<Raw>,
    /// Element ids, each with the block it sits in or before.
    pub anchors: HashMap<String, usize>,
    /// Where each block starts in the source, in bytes.
    pub starts: Vec<usize>,
    pub title: Option<String>,
}

/// What a book's style gives one block. A size or a margin says something about the block
/// only beside those of the rest of the book.
#[derive(Clone, Copy, Default)]
struct Raw {
    size: f32,
    /// How far the first line stands in from the edge, in ems.
    inset: f32,
    /// The first line stands in from the lines after it.
    indented: bool,
    /// A short line all in bold with no full stop, as a heading is written.
    bold_line: bool,
    /// The block has its kind from its tag: a heading, a picture or a break.
    tagged: bool,
    /// The space over the block, in ems.
    above: f32,
    /// The size the heading's own element gives its text, where the block is in one.
    heading: f32,
}

/// How most of a book's text is set. A book can set all of its text large, or all of it in
/// from the edge, and then neither makes a heading or a quotation.
pub struct Usual {
    size: f32,
    inset: f32,
    /// The space over a block, in ems.
    above: f32,
    /// Most paragraphs have an indented first line. A book without that sets its paragraphs
    /// apart with space.
    pub indented: bool,
}

pub fn usual<'a>(parts: impl IntoIterator<Item = &'a Parsed>) -> Usual {
    let (mut sizes, mut insets, mut spaces) = (Vec::new(), Vec::new(), Vec::new());
    let (mut paragraphs, mut indented) = (0, 0);
    for part in parts {
        for (block, raw) in part.blocks.iter().zip(&part.raw).filter(|(_, raw)| !raw.tagged) {
            let weight = block.text.len();
            sizes.push((raw.size, weight));
            insets.push((raw.inset, weight));
            spaces.push((raw.above, weight));
            if block.paragraph {
                paragraphs += weight;
                indented += if raw.indented { weight } else { 0 };
            }
        }
    }
    Usual { size: middle(sizes).unwrap_or(1.0), inset: middle(insets).unwrap_or(0.0), above: middle(spaces).unwrap_or(0.0), indented: 2 * indented > paragraphs }
}

/// The value in the middle of the text: half of the text has a smaller one.
fn middle(mut values: Vec<(f32, usize)>) -> Option<f32> {
    match values.len() {
        0 => return None,
        1 => return (values[0].1 > 0).then_some(values[0].0),
        _ => {}
    }
    values.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let half = values.iter().map(|(_, weight)| weight).sum::<usize>() / 2;
    let mut seen = 0;
    values.into_iter().find(|(_, weight)| {
        seen += weight;
        seen > half
    }).map(|(value, _)| value)
}

impl Parsed {
    /// Decides what each block is from how it is set beside the book's usual text: a short
    /// line set larger is a heading, text set in from the edge is a quotation, and text set
    /// smaller is a caption.
    pub fn settle(&mut self, usual: &Usual) {
        // A page of contents or of notes can be all in large type, and its lines are not
        // headings. A heading is larger than the text of its own page too.
        let own = middle(self.blocks.iter().zip(&self.raw).filter(|(_, raw)| !raw.tagged).map(|(block, raw)| (raw.size, block.text.len())).collect()).unwrap_or(usual.size);
        let lines = self.raw.iter().filter(|raw| !raw.tagged && (raw.size - own).abs() < 0.01).count();
        let body = if lines >= 5 { usual.size.max(own) } else { usual.size };
        for (block, raw) in self.blocks.iter_mut().zip(&self.raw) {
            block.spaced = raw.above - usual.above >= 0.5;
            // "Also by" on a title page is in a heading, and the book sets it as small as its
            // text. It is not the title of a chapter.
            if raw.heading > 0.0 && raw.size <= 0.8 * raw.heading && raw.size <= 1.05 * usual.size {
                block.kind = Kind::Heading(6);
            }
        }
        // The block after a dedication.
        let mut dedication = None;
        for (i, (block, raw)) in self.blocks.iter_mut().zip(&self.raw).enumerate().filter(|(_, (_, raw))| !raw.tagged) {
            let size = raw.size / body;
            let short = (block.text.len() <= 120 || block.text.chars().count() <= 120) && !ruled(&block.text);
            // A dedication or an epigraph is set larger and in italics, and it is not a heading.
            // A heading in italics is in the middle of the page, but a dedication can end with
            // such a line.
            let italic = 2 * block.marks.iter().filter(|mark| mark.italic).map(|mark| mark.range.len()).sum::<usize>() > block.text.len();
            let dedicated = short && (1.1..1.3).contains(&size) && italic && (block.align != Align::Center || dedication == Some(i));
            if dedicated {
                dedication = Some(i + 1);
            }
            let inset = |raw: &Raw| raw.inset - usual.inset >= 0.8;
            // A passage that stands in from the edge can have a title, which stands in with it.
            let titles = inset(raw) && self.raw.get(i + 1).is_some_and(|next| !next.tagged && inset(next));
            if short && size >= 1.3 {
                block.kind = Kind::Heading(2);
            } else if short && size >= 1.1 && !dedicated && !titles {
                block.kind = Kind::Heading(3);
            } else if inset(raw) {
                block.kind = Kind::Quote;
            } else if raw.bold_line && block.kind == Kind::Para {
                // A verse in bold is short too, but it stands in from the edge or in a quotation.
                block.kind = Kind::Heading(3);
            }
            block.small = raw.size / usual.size <= 0.9;
        }
        // Such a rule under a heading is a part of the heading, and not a line of text.
        for i in 1..self.blocks.len() {
            if matches!(self.blocks[i - 1].kind, Kind::Heading(_)) && ruled(&self.blocks[i].text) {
                self.blocks[i] = Block { kind: Kind::Break, ..Block::default() };
            }
        }
        // Quotations in sequence that each start with a number or a letter are a list.
        let numbers: Vec<usize> = self.blocks.iter().map(|block| if block.kind == Kind::Quote && block.marker == 0 { own_marker(&block.text).unwrap_or(0) } else { 0 }).collect();
        for (i, block) in self.blocks.iter_mut().enumerate().filter(|(i, _)| numbers[*i] > 0) {
            if (i > 0 && numbers[i - 1] > 0) || numbers.get(i + 1).is_some_and(|next| *next > 0) {
                block.marker = numbers[i];
            }
        }
    }
}

/// Turns markup into the blocks a reader lays out. `rename` maps a format's own tag names to
/// HTML ones first (FictionBook's `emphasis` to `i`); return the name unchanged otherwise.
pub fn blocks_with(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    let mut parsed = read_with(src, styles, rename);
    let usual = usual([&parsed]);
    parsed.settle(&usual);
    parsed
}

/// As `blocks_with`, for one document of several: `settle` the result with the `usual` style
/// of them all.
pub fn read_with(src: &str, styles: &Styles, rename: impl Fn(&str) -> &str) -> Parsed {
    let mut all = tokens(src);
    let mut b = Builder::new(styles);
    while let Some(token) = all.next() {
        match token {
            Token::Text(text) => b.text(text),
            Token::Tag(tag) => {
                // An empty element inside a sentence does not part it: "A Beautiful Mind<div></div>,
                // starring Russell Crowe" is one line.
                if !tag.close && tag.name == "div" && !b.text.is_empty() {
                    let mut peek = all;
                    if matches!(peek.next(), Some(Token::Tag(next)) if next.close && next.name == "div") {
                        b.waiting.extend(tag.attr("id"));
                        all = peek;
                        continue;
                    }
                }
                let renamed = match &tag.name {
                    Cow::Borrowed(s) => Cow::Borrowed(rename(s)),
                    Cow::Owned(s) => {
                        let r = rename(s);
                        if r == s.as_str() { Cow::Owned(s.clone()) } else { Cow::Owned(r.to_string()) }
                    }
                };
                b.tag(renamed, &tag);
            }
        }
    }
    b.flush();
    b.out
}

/// Like `read_with`, applying any `<style>` blocks inside `src` in the same pass.
pub fn read_with_embedded(src: &str, base: &Styles) -> Parsed {
    let mut tok = tokens(src);
    let mut b = Builder::new(base);
    while let Some(token) = tok.next() {
        match token {
            Token::Text(text) => b.text(text),
            Token::Tag(tag) => {
                if !tag.close && tag.name == "div" && !b.text.is_empty() {
                    let mut peek = tok;
                    if matches!(peek.next(), Some(Token::Tag(next)) if next.close && next.name == "div") {
                        b.waiting.extend(tag.attr("id"));
                        tok = peek;
                        continue;
                    }
                }
                if !tag.close && !tag.empty && tag.name == "style" {
                    // `Tokens::next` has already moved `tok.at` past the CSS body to `</style`.
                    let body_start = tag.at + tag_end(&src.as_bytes()[tag.at..]);
                    let css = &src[body_start..tok.at];
                    if !css.trim().is_empty() {
                        b.styles.to_mut().parse_into(css);
                    }
                }
                b.tag(tag.name.clone(), &tag);
            }
        }
    }
    b.flush();
    b.out
}

pub fn blocks(src: &str) -> Parsed {
    blocks_with(src, &Styles::default(), |name| name)
}

struct Builder<'a, 's> {
    styles: Cow<'s, Styles>,
    out: Parsed,
    text: String,
    marks: Vec<Mark>,
    kind: Option<Kind>,
    start: usize,
    /// Inline single-size fast path: only spills to `sizes` if a second distinct font size appears.
    size_single: Option<(f32, usize)>,
    sizes: Vec<(f32, usize)>,
    /// Whether the block element the text is in is a paragraph or blockquote.
    in_para: bool,
    /// The elements the text is inside, outermost first.
    open: Vec<Open<'a>>,
    scratch: Vec<usize>,
    quote: u32,
    /// Depth inside elements whose text is not book text.
    skip: u32,
    /// Depth inside elements the style sheet does not show.
    hidden: u32,
    in_title: bool,
    /// Inside an `hgroup`, whose parts are the lines of one heading.
    grouped: bool,
    /// The lists the text is inside, innermost last.
    lists: Vec<List>,
    /// The bullet or the number that the next text of a list item starts with.
    marker: String,
    /// How many bytes at the start of the text are that bullet or number.
    marked: usize,
    /// The space that waits over the next block, in ems: the largest of the margins that
    /// meet there, and the heights of the empty elements.
    margin: f32,
    spacer: f32,
    /// The text so far is only a no-break space, which holds an empty line open.
    padded: bool,
    waiting: Vec<String>,
    links: Vec<Link>,
    /// The link being read: where it starts in the text, and its target.
    href: Option<(usize, String)>,
}

#[derive(Default)]
struct List {
    /// The number of the last item, or none for bullets.
    number: Option<u32>,
    /// The blocks that start an item.
    items: Vec<usize>,
}

#[inline]
fn is_block(name: &str) -> bool {
    matches!(name, "p" | "div" | "li" | "td" | "th" | "tr" | "dt" | "dd" | "pre" | "section" | "article" | "body" | "html" | "ul" | "ol" | "table" | "header" | "footer" | "aside" | "figure" | "figcaption" | "center" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "title-info" | "epigraph")
}

#[inline]
fn is_void(name: &str) -> bool {
    matches!(name, "br" | "hr" | "img" | "image" | "meta" | "link" | "input" | "col" | "mbp:pagebreak")
}

const SUPERSCRIPTS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
const SUBSCRIPTS: [char; 10] = ['₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉'];

impl<'a, 's> Builder<'a, 's> {
    fn new(styles: &'s Styles) -> Builder<'a, 's> {
        Builder {
            styles: Cow::Borrowed(styles),
            out: Parsed::default(),
            text: String::new(),
            marks: Vec::new(),
            kind: None,
            start: 0,
            size_single: None,
            sizes: Vec::new(),
            in_para: false,
            open: Vec::with_capacity(16),
            scratch: Vec::new(),
            quote: 0,
            skip: 0,
            hidden: 0,
            in_title: false,
            grouped: false,
            lists: Vec::new(),
            marker: String::new(),
            marked: 0,
            margin: 0.0,
            spacer: 0.0,
            padded: false,
            waiting: Vec::new(),
            links: Vec::new(),
            href: None,
        }
    }

    #[inline]
    fn style(&self) -> Style {
        self.open.last().map_or(Style::default(), |el| el.computed)
    }

    fn tag(&mut self, name_cow: Cow<'a, str>, tag: &Tag<'a>) {
        let name = name_cow.as_ref();
        if tag.close {
            return self.close(name);
        }
        let attrs = TagAttrs::parse(tag.attrs);
        if let Some(raw_id) = attrs.id.or_else(|| if name == "a" { attrs.name } else { None }) {
            self.waiting.push(decode_attr(raw_id).unwrap().into_owned());
        }
        match name {
            "head" | "svg" | "math" | "guide" if !tag.empty => self.flush(),
            "a" => {
                self.close_link();
                let href = attrs
                    .href
                    .or(attrs.l_href)
                    .or(attrs.xlink_href)
                    .and_then(decode_attr)
                    .map(Cow::into_owned)
                    .or_else(|| attrs.filepos.and_then(decode_attr).map(|fp| format!("filepos:{}", fp.trim())));
                self.href = href.map(|href| (self.text.len(), href));
            }
            "br" => self.push_raw('\n'),
            "hr" | "mbp:pagebreak" => {
                self.flush();
                if name == "hr" && self.skip == 0 && self.hidden == 0 {
                    self.place(tag.at, Block { kind: Kind::Break, ..Block::default() }, Raw { tagged: true, ..Raw::default() });
                }
                self.start = tag.at;
            }
            "img" | "image" if self.hidden == 0 => {
                let src = attrs
                    .src
                    .or(attrs.xlink_href)
                    .or(attrs.l_href)
                    .or(attrs.href)
                    .and_then(decode_attr)
                    .map(Cow::into_owned)
                    .or_else(|| attrs.recindex.and_then(decode_attr).map(|rc| format!("recindex:{}", rc.trim())));
                if let Some(src) = src {
                    self.flush();
                    let classes = attrs.class.and_then(decode_attr).unwrap_or(Cow::Borrowed(""));
                    let wide = self.styles.of(name, &classes, &self.open, &mut self.scratch).wide == Some(true) || attrs.width == Some("100%");
                    let alt = attrs.alt.and_then(decode_attr).map(Cow::into_owned).unwrap_or_default();
                    self.place(tag.at, Block { kind: Kind::Image, text: alt, align: Align::Center, wide, image: Some(src), ..Block::default() }, Raw { tagged: true, ..Raw::default() });
                    self.start = tag.at;
                }
            }
            _ => {}
        }
        if name == "hgroup" && !tag.empty {
            self.flush();
            (self.kind, self.start) = (Some(Kind::Heading(2)), tag.at);
        } else if self.grouped && is_block(name) {
            self.push_raw('\n');
        } else if is_block(name) {
            // A title that a file wraps in a block of its own is still the heading it is in.
            let heading = self.kind.filter(|_| self.text.is_empty() && self.open.iter().any(|open| matches!(open.name.as_bytes(), [b'h', b'1'..=b'6'])));
            self.flush();
            self.kind = heading;
            self.start = tag.at;
            self.in_para = matches!(name, "p" | "blockquote");
            match name.as_bytes() {
                [b'h', level @ b'1'..=b'6'] => self.kind = Some(Kind::Heading(level - b'0')),
                // A paragraph ends where the next begins, closed or not.
                b"p" if self.open.last().is_some_and(|top| top.name == "p") => self.pop_open(self.open.len() - 1),
                b"li" => {
                    self.marker = match self.lists.last_mut().and_then(|list| list.number.as_mut()) {
                        Some(number) => {
                            *number = attrs.value.and_then(|value| value.trim().parse().ok()).unwrap_or(*number + 1);
                            format!("{number}. ")
                        }
                        None => "• ".to_string(),
                    }
                }
                _ => {}
            }
        }
        if !tag.empty && !is_void(name) {
            let own = match name {
                "i" | "em" | "cite" | "dfn" | "var" => Style { italic: Some(true), ..Style::default() },
                "b" | "strong" => Style { bold: Some(true), ..Style::default() },
                "sup" => Style { raised: Some(true), ..Style::default() },
                "sub" => Style { lowered: Some(true), ..Style::default() },
                "small" => Style { size: Some(Size::Times(0.83)), ..Style::default() },
                "center" => Style { align: Some(Align::Center), ..Style::default() },
                // Old Mobipocket files size their headings with `<font size="5">`.
                "font" => Style { size: attrs.size.and_then(decode_attr).and_then(|size| font_step(&size)).map(Size::Fixed), ..Style::default() },
                _ => Style { align: attrs.align.filter(|a| a.eq_ignore_ascii_case("center")).map(|_| Align::Center), ..Style::default() },
            };
            let classes = attrs.class.and_then(decode_attr).unwrap_or(Cow::Borrowed(""));
            let inline = attrs.style.and_then(decode_attr).map_or_else(Style::default, |s| declared(&s));
            let style = own.over(self.styles.of(name, &classes, &self.open, &mut self.scratch)).over(inline);
            match style.display {
                Some(Display::None) => self.hidden += 1,
                // A span set as a block stands on a line of its own.
                Some(Display::Block) if !is_block(name) => self.push_raw('\n'),
                _ => {}
            }
            match name {
                "head" | "svg" | "math" | "guide" => self.skip += 1,
                "title" => self.in_title = true,
                "blockquote" => self.quote += 1,
                "hgroup" => self.grouped = true,
                "ul" => self.lists.push(List::default()),
                "ol" => self.lists.push(List { number: Some(0), ..List::default() }),
                _ => {}
            }
            if is_block(name) {
                self.margin = self.margin.max(style.above.unwrap_or(0.0));
            }
            let outer = self.style();
            let computed = style.inside(outer);
            let mark_changed = (outer.italic == Some(true), outer.bold == Some(true)) != (computed.italic == Some(true), computed.bold == Some(true));
            if mark_changed {
                self.close_mark();
            }
            self.open.push(Open {
                name: name_cow,
                classes,
                display: style.display,
                computed,
                blocks: self.out.blocks.len(),
                height: style.height.unwrap_or(0.0),
                below: style.below.unwrap_or(0.0),
            });
            if mark_changed {
                self.open_mark();
            }
        }
    }

    fn close(&mut self, name: &str) {
        let closed = self.open.iter().rev().find(|open| open.name == name).filter(|_| is_block(name)).map(|open| (open.blocks, open.height, open.below));
        if let Some((blocks, height, _)) = closed
            && height > 0.0
            && self.text.is_empty()
            && self.out.blocks.len() == blocks
        {
            self.spacer += height;
            self.padded = false;
        }
        match name {
            "a" => drop(self.close_link()),
            "head" | "svg" | "math" | "guide" | "blockquote" | "hgroup" | "ul" | "ol" => self.flush(),
            "li" => {
                self.flush();
                self.marker.clear();
            }
            name if is_block(name) && !self.grouped => self.flush(),
            _ => {}
        }
        if let Some((_, _, below)) = closed {
            self.margin = self.margin.max(below);
        }
        if let Some(at) = self.open.iter().rposition(|open| open.name == name) {
            self.pop_open(at);
        }
    }

    /// Unwinds the open element stack to `at`, keeping every depth counter in step with it.
    fn pop_open(&mut self, at: usize) {
        let old = self.style();
        let mut breaks = 0usize;
        let mut check_title = false;
        let mut check_grouped = false;
        while self.open.len() > at {
            let closed = self.open.pop().unwrap();
            match closed.display {
                Some(Display::None) => self.hidden = self.hidden.saturating_sub(1),
                Some(Display::Block) if !is_block(&closed.name) => breaks += 1,
                _ => {}
            }
            match closed.name.as_ref() {
                "head" | "svg" | "math" | "guide" => self.skip = self.skip.saturating_sub(1),
                "blockquote" => self.quote = self.quote.saturating_sub(1),
                "ul" | "ol" => {
                    if let Some(list) = self.lists.pop() {
                        self.keep_own_markers(&list.items);
                    }
                }
                "title" => check_title = true,
                "hgroup" => check_grouped = true,
                _ => {}
            }
        }
        if check_title {
            self.in_title = self.open.iter().any(|o| o.name == "title");
        }
        if check_grouped {
            self.grouped = self.open.iter().any(|o| o.name == "hgroup");
        }
        let next = self.style();
        let mark_changed = (old.italic == Some(true), old.bold == Some(true)) != (next.italic == Some(true), next.bold == Some(true));
        if mark_changed {
            self.close_mark();
        }
        for _ in 0..breaks {
            self.push_raw('\n');
        }
        if mark_changed {
            self.open_mark();
        }
    }

    #[inline]
    fn open_mark(&mut self) {
        let style = self.style();
        let (italic, bold) = (style.italic == Some(true), style.bold == Some(true));
        if italic || bold {
            let at = self.text.len();
            self.marks.push(Mark { range: at..at, italic, bold });
        }
    }

    #[inline]
    fn close_mark(&mut self) {
        let at = self.text.len();
        if let Some(mark) = self.marks.last_mut().filter(|m| m.range.end == m.range.start) {
            if at > mark.range.start {
                mark.range.end = at;
            } else {
                self.marks.pop();
            }
        }
    }

    #[inline]
    fn record_size(&mut self, scale: f32, weight: usize) {
        if self.sizes.is_empty() {
            match self.size_single {
                None => self.size_single = Some((scale, weight)),
                Some((s, w)) if s.to_bits() == scale.to_bits() => self.size_single = Some((s, w + weight)),
                Some(prev) => {
                    self.sizes.push(prev);
                    self.sizes.push((scale, weight));
                    self.size_single = None;
                }
            }
        } else {
            self.sizes.push((scale, weight));
        }
    }

    fn text(&mut self, raw: &str) {
        if self.in_title {
            let decoded = if find_byte(raw.as_bytes(), b'&').is_some() { html_escape::decode_html_entities(raw) } else { Cow::Borrowed(raw) };
            let title = decoded.trim();
            if !title.is_empty() {
                self.out.title = Some(title.to_string());
            }
            return;
        }
        if self.skip > 0 || self.hidden > 0 {
            return;
        }
        let style = self.style();
        let (upper, raised, lowered) = (style.upper == Some(true), style.raised == Some(true), style.lowered == Some(true));
        let decoded = if find_byte(raw.as_bytes(), b'&').is_some() { html_escape::decode_html_entities(raw) } else { Cow::Borrowed(raw) };
        let s = decoded.as_ref();

        // Fast bulk-copy path for both ASCII and UTF-8 prose (smart quotes, em-dashes, accents).
        if !upper && !raised && !lowered {
            let bytes = s.as_bytes();
            let len = bytes.len();
            let mut i = 0usize;
            let before_len = self.text.len();
            let mut marker_added = 0usize;
            // Handle boundary with text emitted by the previous token (e.g. `<i>Hello.</i>World`, `“Hi”<i>Bob</i>`).
            if let Some(&last) = self.text.as_bytes().last()
                && (matches!(last, b'.' | b'!' | b'?' | b'"' | b'\'' | b')' | b'A'..=b'Z') || last >= 0x80)
            {
                let mut steps = 0usize;
                while i < len && steps < 3 {
                    let b = bytes[i];
                    if b <= b' ' && b.is_ascii_whitespace() {
                        if !matches!(self.text.as_bytes().last(), Some(b' ' | b'\n')) {
                            if self.text.as_bytes().last().is_some_and(|&l| l.is_ascii_uppercase() || l >= 0x80) {
                                self.mend(' ');
                            }
                            self.text.push(' ');
                        }
                        i += 1;
                        while i < len && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        break;
                    }
                    let c = s[i..].chars().next().unwrap();
                    i += c.len_utf8();
                    if c == '\u{ad}' {
                        continue;
                    }
                    if self.text.as_bytes().last().is_some_and(|&l| l.is_ascii_uppercase() || l >= 0x80) {
                        self.mend(c);
                    }
                    if c.is_whitespace() {
                        if !matches!(self.text.as_bytes().last(), Some(b' ' | b'\n')) {
                            self.text.push(' ');
                        }
                        break;
                    }
                    self.text.push(c);
                    steps += 1;
                }
            }
            let mut had_non_ws = self.text.len() > before_len && !self.text[before_len..].bytes().all(|b| b == b' ');
            while i < len {
                let b = bytes[i];
                if b <= b' ' && b.is_ascii_whitespace() {
                    if !self.text.is_empty() && !matches!(self.text.as_bytes().last(), Some(b' ' | b'\n')) {
                        if self.text.as_bytes().last().is_some_and(|&last| last.is_ascii_uppercase() || last >= 0x80) {
                            self.mend(' ');
                        }
                        self.text.push(' ');
                    }
                    i += 1;
                    while i < len && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    continue;
                }
                if b >= 0x80 {
                    let c = s[i..].chars().next().unwrap();
                    let clen = c.len_utf8();
                    if c == '\u{ad}' {
                        i += clen;
                        continue;
                    }
                    if c.is_whitespace() {
                        if !self.text.is_empty() && !matches!(self.text.as_bytes().last(), Some(b' ' | b'\n')) {
                            if self.text.as_bytes().last().is_some_and(|&last| last.is_ascii_uppercase() || last >= 0x80) {
                                self.mend(c);
                            }
                            self.text.push(' ');
                        }
                        self.padded |= c == '\u{a0}' && self.text.is_empty();
                        i += clen;
                        continue;
                    }
                }
                had_non_ws = true;
                if self.text.is_empty() {
                    self.text.reserve(len - i);
                    if !self.marker.is_empty() {
                        let marker = std::mem::take(&mut self.marker);
                        self.text.push_str(&marker);
                        self.shift(0, marker.len());
                        self.marked = marker.len();
                        marker_added = marker.len();
                    }
                }
                // Scan a whole paragraph-sized run of normal text including single spaces `' '`
                // and common smart punctuation, stopping only at irregular whitespace, soft
                // hyphens, or potential `mend` boundaries (`”` + alnum, `[.!?]` + Upper/quote).
                let run_start = i;
                while i < len {
                    let cur = bytes[i];
                    if cur < 0x80 {
                        if cur <= b' ' {
                            if cur == b' ' {
                                if i + 1 < len {
                                    let next = bytes[i + 1];
                                    if next > b' ' && next < 0x80 {
                                        i += 1;
                                        continue;
                                    }
                                    if next == 0xE2 && i + 3 < len && bytes[i + 2] == 0x80 && matches!(bytes[i + 3], 0x93 | 0x94 | 0x98 | 0x99 | 0x9C | 0x9D | 0xA6) {
                                        i += 1;
                                        continue;
                                    }
                                }
                                break;
                            }
                            if cur.is_ascii_whitespace() {
                                break;
                            }
                            i += 1;
                            continue;
                        }
                        if matches!(cur, b'.' | b'!' | b'?') && i + 1 < len {
                            let next = bytes[i + 1];
                            if next.is_ascii_uppercase() || matches!(next, b'"' | b'\'' | b')') || (next == 0xE2 && i + 3 < len && bytes[i + 2] == 0x80 && bytes[i + 3] == 0x99) {
                                i += 1;
                                break;
                            }
                        }
                        i += 1;
                        continue;
                    }
                    if cur == 0xE2 && i + 2 < len {
                        let b1 = bytes[i + 1];
                        let b2 = bytes[i + 2];
                        if b1 == 0x80 && matches!(b2, 0x93 | 0x94 | 0x98 | 0x99 | 0x9C | 0xA6) {
                            i += 3;
                            continue;
                        }
                        if b1 == 0x81 && b2 == 0xA0 {
                            i += 3;
                            continue;
                        }
                        if b1 == 0x80 && b2 == 0x9D {
                            i += 3;
                            if i < len && bytes[i] != b' ' && !bytes[i].is_ascii_whitespace() {
                                break;
                            }
                            continue;
                        }
                    }
                    let c = s[i..].chars().next().unwrap();
                    if c == '\u{ad}' || c.is_whitespace() {
                        break;
                    }
                    i += c.len_utf8();
                }
                if i > run_start {
                    self.text.push_str(&s[run_start..i]);
                }
                if i < len && !bytes[i].is_ascii_whitespace() {
                    let prev_byte = self.text.as_bytes().last().copied().unwrap_or(0);
                    let mut look = i;
                    if matches!(prev_byte, b'.' | b'!' | b'?') {
                        if matches!(bytes[look], b'"' | b'\'' | b')') {
                            self.text.push(bytes[look] as char);
                            look += 1;
                        } else if bytes[look] == 0xE2 && look + 2 < len && bytes[look + 1] == 0x80 && bytes[look + 2] == 0x99 {
                            self.text.push_str(&s[look..look + 3]);
                            look += 3;
                        }
                        if look < len {
                            let c = s[look..].chars().next().unwrap();
                            if c.is_uppercase() {
                                self.text.push(c);
                                look += c.len_utf8();
                                if look < len {
                                    let after = s[look..].chars().next().unwrap();
                                    if after != '\u{ad}' {
                                        self.mend(after);
                                    }
                                }
                            }
                        }
                        i = look;
                    } else if prev_byte == 0x9D && self.text.ends_with('”') {
                        let next_c = s[i..].chars().next().unwrap();
                        if next_c != '\u{ad}' {
                            self.mend(next_c);
                        }
                    }
                }
            }
            if had_non_ws {
                self.record_size(style.scale(), self.text.len().saturating_sub(before_len + marker_added).max(1));
            }
            return;
        }
        let trimmed_len = raw.trim().len();
        if trimmed_len > 0 {
            self.record_size(style.scale(), trimmed_len);
        }
        // Fallback path for uppercase transform or superscript digits.
        for c in s.chars().filter(|c| *c != '\u{ad}') {
            if self.text.as_bytes().last().is_some_and(|&last| last.is_ascii_uppercase() || last >= 0x80) {
                self.mend(c);
            }
            if c.is_whitespace() {
                if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                    self.text.push(' ');
                }
                self.padded |= c == '\u{a0}' && self.text.is_empty();
                continue;
            }
            if self.text.is_empty() && !self.marker.is_empty() {
                let marker = std::mem::take(&mut self.marker);
                self.text.push_str(&marker);
                self.shift(0, marker.len());
                self.marked = marker.len();
            }
            match c {
                '0'..='9' if raised => self.text.push(SUPERSCRIPTS[(c as u8 - b'0') as usize]),
                '0'..='9' if lowered => self.text.push(SUBSCRIPTS[(c as u8 - b'0') as usize]),
                c if upper => self.text.extend(c.to_uppercase()),
                c => self.text.push(c),
            }
        }
    }

    /// Puts back the space that some files lose between two sentences: "wisely.Whoever" and
    /// "You!”Then". `next` is the character about to join the text.
    fn mend(&mut self, next: char) {
        if self.text.ends_with('”') && next.is_alphanumeric() {
            let at = self.text.len();
            self.text.push(' ');
            self.shift(at, 1);
            return;
        }
        let mut back = self.text.chars().rev();
        let Some(capital) = back.next().filter(|c| c.is_uppercase()) else { return };
        // A capital alone can be an initial, or the end of "Ph.D". One that starts a word starts a sentence.
        if !next.is_lowercase() && !(next.is_whitespace() && matches!(capital, 'A' | 'I')) {
            return;
        }
        let mut before = back.next();
        if matches!(before, Some('’' | '"' | '\'' | ')')) {
            before = back.next();
        }
        let sentence_ends = matches!(before, Some('.' | '!' | '?')) && back.next().is_some_and(char::is_lowercase);
        if !sentence_ends {
            return;
        }
        let word = self.text.rsplit([' ', '\n']).next().unwrap_or_default();
        if !word.contains(['/', '@']) && !word.starts_with("www.") {
            let at = self.text.len() - capital.len_utf8();
            self.text.insert(at, ' ');
            self.shift(at, 1);
        }
    }

    /// Moves the marks and the links along after `by` bytes went into the text at `at`.
    fn shift(&mut self, at: usize, by: usize) {
        let moved = |range: &mut Range<usize>| {
            let open = range.start == range.end;
            if range.end > at || (open && range.end >= at) {
                range.end += by;
            }
            if range.start >= at {
                range.start += by;
            }
        };
        self.marks.iter_mut().for_each(|mark| moved(&mut mark.range));
        self.links.iter_mut().for_each(|link| moved(&mut link.range));
        if let Some((start, _)) = &mut self.href
            && *start >= at
        {
            *start += by;
        }
    }

    fn push_raw(&mut self, c: char) {
        if c == '\n' {
            if self.text.is_empty() || self.skip > 0 || self.hidden > 0 {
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
        // A paragraph that holds only a no-break space is an empty line.
        let padded = std::mem::take(&mut self.padded);
        if self.text.is_empty() {
            self.spacer += if padded { 1.0 } else { 0.0 };
            self.kind = None;
            self.size_single = None;
            self.sizes.clear();
            self.marks.clear();
            self.links.clear();
        } else {
            self.emit();
        }
        self.open_mark();
        self.href = href.map(|href| (0, href));
    }

    fn emit(&mut self) {
        let style = self.style();
        // The first line stands out to the left of the others, in the room that a margin gives it.
        let hang = style.indent.map_or(0.0, |indent| -indent).max(0.0);
        let hang = if hang >= 0.5 && style.margin.unwrap_or(0.0) + style.padding.unwrap_or(0.0) >= 0.9 * hang { hang } else { 0.0 };
        if let Some(at) = glued(&self.text).filter(|_| hang > 0.0) {
            self.text.insert(at, ' ');
            self.shift(at, 1);
        }
        let text = std::mem::take(&mut self.text);
        let end = text.len();
        let marks: Vec<Mark> = if self.marks.is_empty() {
            Vec::new()
        } else {
            std::mem::take(&mut self.marks)
                .into_iter()
                .map(|m| Mark { range: m.range.start..m.range.end.min(end), ..m })
                .filter(|m| m.range.start < m.range.end)
                .collect()
        };
        let bold_line = marks.len() == 1 && marks[0].bold && !marks[0].italic && marks[0].range == (0..end) && text.split_whitespace().count() <= 12 && !text.ends_with('.') && style.align != Some(Align::End);
        let heading = self.open.iter().rev().find(|open| matches!(open.name.as_bytes(), [b'h', b'1'..=b'6'])).map_or(0.0, |open| open.computed.scale());
        let block_size = match self.size_single.take() {
            Some((s, w)) if w > 0 => s,
            _ => middle(std::mem::take(&mut self.sizes)).unwrap_or(1.0),
        };
        let raw = Raw { size: block_size, inset: style.inset(), indented: style.indent.is_some_and(|indent| indent > 0.2), bold_line, tagged: self.kind.is_some(), heading, ..Raw::default() };
        let kind = self.kind.take().unwrap_or(if self.quote > 0 { Kind::Quote } else { Kind::Para });
        let links = std::mem::take(&mut self.links);
        let paragraph = self.in_para;
        let marked = std::mem::take(&mut self.marked);
        if let Some(list) = self.lists.last_mut().filter(|_| marked > 0) {
            list.items.push(self.out.blocks.len());
        }
        // A paragraph with a hanging indent that starts with a number is an item of a list too.
        let numbered = marked == 0 && hang > 0.0 && text.starts_with(|c: char| c.is_ascii_digit());
        let marker = if numbered { own_marker(&text).unwrap_or(0) } else if marked == 0 { own_bullet(&text) } else { marked };
        let unindented = style.indent.is_some_and(|indent| indent.abs() <= 0.2);
        self.place(self.start, Block { kind, text, marks, links, align: style.align.unwrap_or_default(), paragraph, marker, hang, unindented, ..Block::default() }, raw);
    }

    /// Takes the bullets off a list whose items number themselves, so that an item reads
    /// "ii. Kelly wins" and not "• ii. Kelly wins". The item's own number is its marker then.
    fn keep_own_markers(&mut self, items: &[usize]) {
        let own = |block: &Block| own_marker(&block.text[block.marker..]);
        if items.is_empty() || !items.iter().all(|&item| own(&self.out.blocks[item]).is_some()) {
            return;
        }
        for &item in items {
            let block = &mut self.out.blocks[item];
            let (cut, kept) = (block.marker, own(block).unwrap_or(0));
            block.text.drain(..cut);
            block.marker = kept;
            let back = |range: &mut Range<usize>| *range = range.start.saturating_sub(cut)..range.end.saturating_sub(cut);
            block.marks.iter_mut().for_each(|mark| back(&mut mark.range));
            block.links.iter_mut().for_each(|link| back(&mut link.range));
        }
    }

    /// Adds a block, and points the ids read since the last one at it.
    fn place(&mut self, at: usize, block: Block, raw: Raw) {
        for id in self.waiting.drain(..) {
            self.out.anchors.entry(id).or_insert(self.out.blocks.len());
        }
        self.out.starts.push(at);
        self.out.blocks.push(block);
        self.out.raw.push(Raw { above: std::mem::take(&mut self.margin) + std::mem::take(&mut self.spacer), ..raw });
    }
}

/// How many bytes at the start of a list item are a number or a letter that the text gives
/// itself, with the space after it: "ii. ", "3) " or "(a) ".
fn own_marker(text: &str) -> Option<usize> {
    let (word, _) = text.split_once(' ')?;
    let inner = word.strip_prefix('(').unwrap_or(word).strip_suffix(['.', ')'])?;
    let digits = inner.len() <= 3 && inner.bytes().all(|b| b.is_ascii_digit());
    let roman = inner.len() <= 4 && inner.bytes().all(|b| matches!(b.to_ascii_lowercase(), b'i' | b'v' | b'x'));
    let letter = inner.len() == 1 && inner.bytes().all(|b| b.is_ascii_alphabetic());
    (!inner.is_empty() && (digits || roman || letter)).then_some(word.len() + 1)
}

/// The text is only underscores or dashes: a rule that a file draws with text.
fn ruled(text: &str) -> bool {
    text.chars().count() >= 3 && text.chars().all(|c| matches!(c, '_' | '-' | '–' | '—' | '─' | '━' | '='))
}

/// How many bytes at the start of a paragraph are a bullet that the text gives itself, with
/// the space after it.
fn own_bullet(text: &str) -> usize {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(bullet @ ('•' | '◦' | '▪' | '■' | '●' | '○' | '‣')), Some(' ')) => bullet.len_utf8() + 1,
        _ => 0,
    }
}

/// Where the space is missing in "12.See the paper": after the number that starts a note.
fn glued(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let after = text[digits..].strip_prefix('.')?;
    ((1..=3).contains(&digits) && after.starts_with(|c: char| c.is_alphabetic() || matches!(c, '“' | '‘' | '"'))).then_some(digits + 1)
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
        assert_eq!((p.blocks[0].kind, p.blocks[0].align), (Kind::Heading(2), Align::Center));
        assert_eq!(p.blocks[1].kind, Kind::Heading(3));
        assert_eq!(p.blocks[1].links[0].range, 0..15);
        assert_eq!(p.blocks[2].marks, vec![Mark { range: 4..9, italic: true, bold: false }]);
        assert_eq!(p.blocks[3].kind, Kind::Para);
    }

    #[test]
    fn a_document_brings_its_own_styles() {
        let page = "<html><head><style type=\"text/css\">p.s4 {font-weight: bold} p.s5 {font-style: italic; font-weight: bold} p.s6 {font-style: italic; text-align: right}</style></head><body><p class=\"s4\">1. AIMLESSNESS: &nbsp;People are aimless.</p><p class=\"s5\">Psalm 23:5</p><p class=\"s6\">Numbers 27</p><div style=\"text-align: center\">Mid</div></body></html>";
        let p = blocks_with(page, &Styles::parse(&embedded(page)), |name| name);
        assert_eq!((p.blocks[0].kind, p.blocks[0].text.as_str(), p.blocks[0].paragraph), (Kind::Para, "1. AIMLESSNESS: People are aimless.", true));
        assert!(p.blocks[0].marks[0].bold);
        assert_eq!(p.blocks[1].kind, Kind::Para);
        assert_eq!(p.blocks[2].align, Align::End);
        assert_eq!((p.blocks[3].align, p.blocks[3].paragraph), (Align::Center, false));
        assert!(!usual([&p]).indented);
    }

    #[test]
    fn a_rule_for_text_inside_an_element_stays_inside_it() {
        let styles = Styles::parse("blockquote.excerpt p { font-style: italic } div.copyright > p { text-align: center } p:first-letter { font-size: 3em } p + p { font-weight: bold } p.a.b { text-align: right } p { text-align: left }");
        let p = blocks_with("<p>Plain.</p><p class=\"b a\">Right.</p><blockquote class=\"excerpt\"><div><p>Said.</p></div></blockquote>", &styles, |name| name);
        assert_eq!((p.blocks[0].kind, p.blocks[0].align, p.blocks[0].marks.len()), (Kind::Para, Align::Start, 0));
        assert_eq!((p.blocks[1].align, p.blocks[1].marks.len()), (Align::End, 0));
        assert_eq!(p.blocks[2].marks, vec![Mark { range: 0..5, italic: true, bold: false }]);
    }

    #[test]
    fn a_later_rule_takes_emphasis_away() {
        let styles = Styles::parse("p { font-weight: bold; font-style: italic } p.plain { font-weight: normal } span.up { font-style: normal; text-transform: uppercase }");
        let p = blocks_with("<p class=\"plain\">One <span class=\"up\">two</span></p>", &styles, |name| name);
        assert_eq!(p.blocks[0].text, "One TWO");
        assert_eq!(p.blocks[0].marks, vec![Mark { range: 0..4, italic: true, bold: false }]);
    }

    #[test]
    fn sizes_and_margins_count_beside_the_rest_of_the_book() {
        let styles = Styles::parse("body { margin: 0 1em } p { font-size: 1.2em; text-indent: 1em } p.verse { margin-left: 2em; text-indent: 0 } p.ref { font-size: 0.9em } p.head { font-size: 1.6em }");
        let page = "<body><p class=\"head\">Crumbs</p><p>Short line.</p><p>A longer paragraph of ordinary text follows here.</p><p class=\"verse\">Gather up the fragments.</p><p class=\"ref\">John 6:12</p></body>";
        let p = blocks_with(page, &styles, |name| name);
        let kinds: Vec<_> = p.blocks.iter().map(|b| (b.kind, b.small)).collect();
        assert_eq!(kinds, [(Kind::Heading(2), false), (Kind::Para, false), (Kind::Para, false), (Kind::Quote, false), (Kind::Para, true)]);
        assert!(usual([&p]).indented);
    }

    #[test]
    fn a_fixed_size_does_not_grow_inside_another() {
        let p = blocks("<p style=\"font-size: 14pt\"><span style=\"font-size: 14pt\">Body text set large all through, in a paragraph and in the span inside it.</span></p><p style=\"font-size: 14pt\"><span style=\"font-size: 120%\">A head</span></p>");
        assert_eq!((p.blocks[0].kind, p.blocks[1].kind), (Kind::Para, Kind::Heading(3)));
    }

    #[test]
    fn a_space_lost_between_sentences_comes_back() {
        let p = blocks("<p>He fed them all.A small lunch! <b>I</b> say, “You!”Then he left.Whoever has a Ph.D or a B.Sc knows www.Example.com.</p>");
        assert_eq!(p.blocks[0].text, "He fed them all. A small lunch! I say, “You!” Then he left. Whoever has a Ph.D or a B.Sc knows www.Example.com.");
        assert_eq!(&p.blocks[0].text[p.blocks[0].marks[0].range.clone()], "I");
    }

    #[test]
    fn list_items_start_with_a_bullet_or_a_number() {
        let p = blocks("<ul><li>One</li><li><p><a href=\"x\">Two</a></p></li></ul><ol><li>First</li><li>Verse<sup>12</sup> <span style=\"display: none\">gone</span><span style=\"display: block\">Next line</span></li></ol>");
        let texts: Vec<_> = p.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["• One", "• Two", "1. First", "2. Verse¹²\nNext line"]);
        assert_eq!(p.blocks[1].links[0].range, 4..7);
    }

    #[test]
    fn a_list_that_numbers_itself_gets_no_bullets() {
        let p = blocks("<ul><li>i. Rudy <i>wins</i>.</li><li>ii. Kelly wins.</li></ul><ol><li value=\"3\">Third</li><li>Fourth</li></ol><ul><li>A. is a letter</li><li>Plain</li></ul>");
        let items: Vec<_> = p.blocks.iter().map(|b| (b.text.as_str(), b.marker)).collect();
        assert_eq!(items, [("i. Rudy wins.", 3), ("ii. Kelly wins.", 4), ("3. Third", 3), ("4. Fourth", 3), ("• A. is a letter", 4), ("• Plain", 4)]);
        assert_eq!(p.blocks[0].marks, vec![Mark { range: 8..12, italic: true, bold: false }]);
    }

    #[test]
    fn a_title_in_a_block_of_its_own_is_still_a_heading() {
        let p = blocks("<h2><blockquote>Ten Tales<br/> of Strategy</blockquote></h2><blockquote>We begin.</blockquote>");
        let seen: Vec<_> = p.blocks.iter().map(|b| (b.kind, b.text.as_str())).collect();
        assert_eq!(seen, [(Kind::Heading(2), "Ten Tales\nof Strategy"), (Kind::Quote, "We begin.")]);
    }

    #[test]
    fn larger_lines_are_not_always_headings() {
        let styles = Styles::parse("span.big { font-size: 1.29em } p.in { text-indent: 5% } h2 { font-size: 1.6em } .names { font-size: 0.6em }");
        let body = "<p class=\"in\">A paragraph of ordinary text, which is long enough to be the usual size of the book.</p>";
        let big = |text: &str| format!("<p><span class=\"big\">{text}</span></p>");
        let middle = |text: &str| format!("<center>{}</center>", big(&format!("<i>{text}</i>")));
        let text = [middle("A title in italics"), big("<i>To all our students</i>"), middle("(and to Seth)"), body.into(), big("One head"), body.into(), middle("A head in italics"), "<h2><span class=\"names\">Also by the authors</span></h2><h2>Ten Tales</h2>".into()].concat();
        let contents = ["Preface", "Part I", "1. Ten Tales", "2. Games", "Notes"].map(big).concat();
        let mut pages = [read_with(&text, &styles, |name| name), read_with(&contents, &styles, |name| name)];
        let usual = usual(&pages);
        assert!(usual.indented);
        pages.iter_mut().for_each(|page| page.settle(&usual));
        let kinds = |page: &Parsed| page.blocks.iter().map(|b| b.kind).collect::<Vec<_>>();
        assert_eq!(kinds(&pages[0]), [Kind::Heading(3), Kind::Para, Kind::Para, Kind::Para, Kind::Heading(3), Kind::Para, Kind::Heading(3), Kind::Heading(6), Kind::Heading(2)]);
        assert_eq!(kinds(&pages[1]), [Kind::Para; 5]);
    }

    #[test]
    fn the_space_and_the_hanging_indents_of_a_book_are_kept() {
        let styles = Styles::parse("p { text-indent: 5%; margin: 0 } .gap { height: 3% } .apart { margin: 5% 0 0 } .hang { text-indent: -12%; margin: 0 0 0 12% } .on { text-indent: 0 }");
        let body = "A paragraph of ordinary text, which is long enough to be the usual text of the book.";
        let page = format!("<p>{body} {body} {body}</p><p>{body}</p><div class=\"gap\">&nbsp;</div><p>{body}</p><p>&nbsp;</p><p>{body}</p><p class=\"apart\">{body}</p><p class=\"hang\">To all,<br/>from us</p><p class=\"hang\"><a href=\"#back\">12.</a>A note</p><p class=\"on\">H<sub>2</sub>O<div></div> is water</p>");
        let p = blocks_with(&page, &styles, |name| name);
        let seen: Vec<_> = p.blocks[1..].iter().map(|b| (b.spaced, b.hang > 3.0, b.marker, b.unindented)).collect();
        assert_eq!(seen, [(false, false, 0, false), (true, false, 0, false), (true, false, 0, false), (true, false, 0, false), (false, true, 0, false), (false, true, 4, false), (false, false, 0, true)]);
        assert_eq!((p.blocks[6].text.as_str(), &p.blocks[6].links[0].range), ("12. A note", &(0..3)));
        assert_eq!(p.blocks[7].text, "H₂O is water");
    }

    #[test]
    fn rules_lists_and_titled_passages_come_from_plain_text() {
        let styles = Styles::parse("p { text-indent: 1em } blockquote { margin: 0 0 0 2em } .big { font-size: 1.25em } .head { font-size: 1.5em }");
        let body = "<p>A paragraph of ordinary text, which is long enough to be the usual text of the book.</p>";
        let page = format!("<p class=\"head\">Notes</p><p class=\"head\">_____</p>{body}<blockquote><span class=\"big\"><b>THINK ABOUT THIS</b></span></blockquote><blockquote>A) One part</blockquote><blockquote>B) Two parts</blockquote>{body}<p>• A point</p><p>-----</p>");
        let p = blocks_with(&page, &styles, |name| name);
        let seen: Vec<_> = p.blocks.iter().map(|b| (b.kind, b.marker)).collect();
        assert_eq!(seen, [(Kind::Heading(2), 0), (Kind::Break, 0), (Kind::Para, 0), (Kind::Quote, 0), (Kind::Quote, 3), (Kind::Quote, 3), (Kind::Para, 0), (Kind::Para, 4), (Kind::Para, 0)]);
    }

    #[test]
    fn old_markup_sizes_and_centres_with_attributes() {
        let p = blocks("<p align=\"center\"><font size=\"5\">II</font></p><p align=\"justify\">One evening.</p>");
        assert_eq!((p.blocks[0].kind, p.blocks[0].align), (Kind::Heading(2), Align::Center));
        assert_eq!((p.blocks[1].kind, p.blocks[1].align), (Kind::Para, Align::Start));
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
    fn a_stray_quote_does_not_swallow_what_follows_a_tag() {
        let p = blocks("<p><span class=\"badge\"\">one</span> two <a title = \"a > b\">three</a></p>");
        assert_eq!(p.blocks[0].text, "one two three");
    }

    #[test]
    fn attributes_read_with_any_quotes() {
        let Some(Token::Tag(tag)) = tokens("<item id=one href='a b.xhtml' media-type=text/css />").next() else { panic!() };
        assert_eq!(tag.attr("href").as_deref(), Some("a b.xhtml"));
        assert_eq!(tag.attr("media-type").as_deref(), Some("text/css"));
        assert!(tag.empty);
    }

    #[test]
    fn malformed_tags_and_extreme_styles_keep_parser_invariants() {
        // Extreme relative font step does not overflow i32.
        let p = blocks(r#"<p><font size="+2147483645">big</font></p>"#);
        assert_eq!(p.blocks[0].text, "big");

        // Unclosed and self-closing tags do not leak depth counters.
        assert_eq!(blocks(r#"<p style="display:none">secret<p>shown</p>"#).blocks[0].text, "shown");
        assert_eq!(blocks("<div><blockquote>a</div><p>plain</p>").blocks[1].kind, Kind::Para);
        assert_eq!(blocks("<blockquote/><p>plain</p>").blocks[0].kind, Kind::Para);
        assert_eq!(blocks("<div><svg></div><p>kept</p>").blocks[0].text, "kept");
        let title_empty = blocks("<title/><p>body</p>");
        assert_eq!(title_empty.blocks[0].text, "body");
        assert_eq!(title_empty.title, None);

        // Self-closing script and style tags do not swallow what follows.
        assert_eq!(blocks(r#"<html><head><script src="a.js"/></head><body><p>Hello</p></body></html>"#).blocks[0].text, "Hello");
        assert!(embedded(r#"<style type="text/css"/><p>Hello</p>"#).trim().is_empty());

        // Deeply nested relative sizes stay positive and finite.
        let shrink = r#"<span style="font-size:0.5em">"#.repeat(160);
        let grow = r#"<span style="font-size:2em">"#.repeat(160);
        let close = "</span>".repeat(160);
        let small = blocks(&format!("<p>{shrink}Long body paragraph dominating the median size.{close}</p><p>{shrink}<span style=\"font-size:2em\">Subhead</span>{close}</p>"));
        assert_eq!(small.blocks[1].kind, Kind::Heading(2));
        let large = blocks(&format!("<p>{grow}Long body paragraph dominating the median size.{close}</p><p>{grow}<span style=\"font-size:0.5em\">Caption note</span>{close}</p>"));
        assert!(large.blocks[1].small);
        assert!(length("NaNem").is_none());
        assert!(length("1e38in").is_none());

        // Block start offsets stay monotonically non-decreasing across inline images and rules.
        let img = blocks(r#"<p>before<img src="recindex:1"/>after</p>"#);
        assert!(img.starts.windows(2).all(|w| w[0] <= w[1]), "unsorted starts: {:?}", img.starts);

        // Space restored after a closing quote stays outside the following mark.
        let quoted = blocks("<p>“Hello”<i>World</i></p>");
        assert_eq!(quoted.blocks[0].text, "“Hello” World");
        assert_eq!(&quoted.blocks[0].text[quoted.blocks[0].marks[0].range.clone()], "World");
    }
}
